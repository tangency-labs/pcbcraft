use super::*;
use crate::{
    board::track::tests::routed_fixture,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed, test_board_path},
};

/// A schematic project with one empty board, built only through shared commands.
fn board_fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
}

/// The addressed board's UUID, as GUI and agents read it from inspection.
fn board_id(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

/// Submit an edit with the current board and revision, as GUI and agents do.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["board"] = json!(board_id(session));
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// Create a net class through its shared command and return its identity.
fn class(session: &mut Session, name: &str) -> Uuid {
    session.apply(crate::net_classes::CREATE, &json!({"expected_revision":session.revision(),"name":name,"rules":{}})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// A complete definition; callers change single fields.
fn definition(name: &str, kind: &str, scope: Value, value_nm: i64) -> Value {
    json!({"name":name,"kind":kind,"scope":scope,"value_nm":value_nm,"priority":0,"enabled":{"live":true,"full":true}})
}

/// Create a rule and return the identity it was given.
fn create(session: &mut Session, definition: Value) -> Uuid {
    let before: Vec<_> = session.project().unwrap().board.design_rules.iter().map(|rule| rule.id).collect();
    edit(session, CREATE, json!({"definition":definition})).unwrap();
    session.project().unwrap().board.design_rules.iter().find(|rule| !before.contains(&rule.id)).unwrap().id
}

/// The rules as reported by the shared read command.
fn inspect(session: &mut Session) -> Value {
    session.execute(INSPECT, &json!({"board":board_id(session)})).unwrap()["rules"].clone()
}

/// Save to split documents and to a packed archive, reopen both, and return the reopened rules.
fn reopen(session: &Session) -> Vec<Rule> {
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(documents, encode_documents(reopened.clone()).unwrap());
    let archive = encode_packed(project).unwrap();
    assert_eq!(reopened.board.design_rules, decode_packed(&archive).unwrap().project.board.design_rules);
    reopened.board.design_rules.clone()
}

/// The piece's done test: create, read back, update and remove rules on a synthetic board; ids
/// survive save and reload; live and full enabling are independent; every edit is one undo step;
/// and a class named by a rule scope cannot be removed, with the rule id in the refusal.
#[test]
fn rules_round_trip_with_stable_ids_one_undo_step_each_and_guard_their_classes() {
    let mut session = board_fixture();
    let power = class(&mut session, "Power");
    // Board-wide and class-scoped rules of the same kind; the class rule is the more specific one.
    let start = session.revision();
    let board_rule = create(&mut session, definition("Board clearance", "clearance_nm", json!({}), 200_000));
    assert_eq!(session.revision(), start + 1);
    let class_rule = create(&mut session, definition("Power clearance", "clearance_nm", json!({"net_classes":[power]}), 400_000));
    let listed = inspect(&mut session);
    assert_eq!(listed.as_array().unwrap().len(), 2);
    let saved_rule = listed.as_array().unwrap().iter().find(|rule| rule["id"] == json!(class_rule)).unwrap();
    assert_eq!(saved_rule["revision"], 1);
    assert_eq!(saved_rule["scope"], json!({"net_classes":[power]}));
    assert_eq!(saved_rule["value_nm"], 400_000);
    let rules = &session.project().unwrap().board.design_rules;
    assert_eq!(rules.iter().find(|rule| rule.id == board_rule).unwrap().scope.level(), Level::Board);
    assert_eq!(rules.iter().find(|rule| rule.id == class_rule).unwrap().scope.level(), Level::Class);
    assert_eq!(reopen(&session), session.project().unwrap().board.design_rules);

    // Disabling the live check leaves the full check on; the identity stays and the revision rises.
    let before_update = session.snapshot().unwrap();
    let mut disabled = definition("Power clearance", "clearance_nm", json!({"net_classes":[power]}), 400_000);
    disabled["enabled"]["live"] = json!(false);
    let revision = session.revision();
    edit(&mut session, UPDATE, json!({"rule":class_rule,"definition":disabled})).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let updated = session.project().unwrap().board.design_rules.iter().find(|rule| rule.id == class_rule).unwrap().clone();
    assert_eq!((updated.revision, updated.enabled), (2, Enabled { live: false, full: true }));
    let reopened = reopen(&session);
    assert_eq!(reopened.iter().find(|rule| rule.id == class_rule).unwrap().enabled, Enabled { live: false, full: true });
    // The same fields again change nothing and add no history.
    edit(&mut session, UPDATE, json!({"rule":class_rule,"definition":disabled})).unwrap();
    assert_eq!(session.revision(), revision + 1);
    // One undo step restores the rule as it was before the update.
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before_update, &session.snapshot().unwrap());
    session.apply("edit.redo", &Value::Null).unwrap();

    // The class is referenced by the rule: removal is refused even with a rebind, naming the rule.
    let other = class(&mut session, "Other");
    let guarded = session.snapshot().unwrap();
    for extra in [json!({}), json!({"rebind":other})] {
        let mut params = json!({"expected_revision":session.revision(),"class":power});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let error = session.apply(crate::net_classes::REMOVE, &params).unwrap_err().to_string();
        assert!(error.contains(&class_rule.to_string()), "{error}");
        assert!(!error.contains(&board_rule.to_string()), "{error}");
        assert!(Arc::ptr_eq(&guarded, &session.snapshot().unwrap()));
    }
    assert_eq!(referencing(session.project().unwrap(), power), vec![class_rule]);

    // Removing the rule is one undo step and frees the class.
    let before_remove = session.snapshot().unwrap();
    edit(&mut session, REMOVE, json!({"rule":class_rule})).unwrap();
    assert_eq!(inspect(&mut session).as_array().unwrap().len(), 1);
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before_remove, &session.snapshot().unwrap());
    session.apply("edit.redo", &Value::Null).unwrap();
    session.apply(crate::net_classes::REMOVE, &json!({"expected_revision":session.revision(),"class":power})).unwrap();
    assert_eq!(reopen(&session).iter().map(|rule| rule.id).collect::<Vec<_>>(), vec![board_rule]);
}

/// Each refusal leaves the project untouched; each bound has a last accepted and a first refused case.
#[test]
fn invalid_stale_and_unknown_requests_change_nothing() {
    let mut session = board_fixture();
    let power = class(&mut session, "Power");
    let rule = create(&mut session, definition("Edge", "edge_clearance_nm", json!({}), 0));
    let (_, max) = Property::ClearanceNm.range();
    let (min_via, _) = Property::MinViaDrillNm.range();
    // Last accepted values at each end of the supported ranges.
    for good in [
        definition("Edge", "clearance_nm", json!({}), 0),
        definition("Edge", "clearance_nm", json!({}), max),
        definition("Edge", "min_via_drill_nm", json!({}), min_via),
        definition("Edge", "clearance_nm", json!({"net_classes":[power]}), 1),
    ] {
        edit(&mut session, UPDATE, json!({"rule":rule,"definition":good})).unwrap();
    }
    let saved = session.snapshot().unwrap();
    let mut unknown_field = definition("Edge", "clearance_nm", json!({}), 1);
    unknown_field["layer"] = json!("top");
    let mut unknown_scope = definition("Edge", "clearance_nm", json!({}), 1);
    unknown_scope["scope"]["layers"] = json!([]);
    let mut negative_priority = definition("Edge", "clearance_nm", json!({}), 1);
    negative_priority["priority"] = json!(-1);
    // First refused values, unknown classes and fields, and malformed scopes.
    for bad in [
        definition("Edge", "clearance_nm", json!({}), -1),
        definition("Edge", "clearance_nm", json!({}), max + 1),
        definition("Edge", "min_via_drill_nm", json!({}), min_via - 1),
        definition("Edge", "clearance_nm", json!({"net_classes":[Uuid::from_u128(7)]}), 1),
        definition("Edge", "clearance_nm", json!({"net_classes":[]}), 1),
        definition("Edge", "clearance_nm", json!({"net_classes":[power, power]}), 1),
        definition("", "clearance_nm", json!({}), 1),
        definition("Edge", "creepage_nm", json!({}), 1),
        unknown_field,
        unknown_scope,
        negative_priority,
    ] {
        assert!(matches!(edit(&mut session, UPDATE, json!({"rule":rule,"definition":bad.clone()})), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(matches!(edit(&mut session, CREATE, json!({"definition":bad.clone()})), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
    }
    let good = definition("Edge", "clearance_nm", json!({}), 5);
    // A stale revision, an unknown rule, a foreign board and a missing board are refused.
    let stale = json!({"board":board_id(&session),"expected_revision":session.revision() - 1,"rule":rule,"definition":good});
    assert!(matches!(session.apply(UPDATE, &stale), Err(CommandError::StaleRevision { .. })));
    assert!(matches!(edit(&mut session, UPDATE, json!({"rule":Uuid::from_u128(9),"definition":good})), Err(CommandError::NotFound(_))));
    assert!(matches!(edit(&mut session, REMOVE, json!({"rule":Uuid::from_u128(9)})), Err(CommandError::NotFound(_))));
    let foreign = json!({"board":Uuid::from_u128(3),"expected_revision":session.revision(),"rule":rule});
    assert!(matches!(session.apply(REMOVE, &foreign), Err(CommandError::NotFound(_))));
    let missing = json!({"expected_revision":session.revision(),"rule":rule});
    assert!(matches!(session.apply(REMOVE, &missing), Err(CommandError::InvalidParams(_))));
    assert!(matches!(session.execute(INSPECT, &json!({})), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
}

/// A schematic-only project has no board to own rules.
#[test]
fn rules_need_a_board() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let params = json!({"board":Uuid::from_u128(1),"expected_revision":session.revision(),"definition":definition("A","clearance_nm",json!({}),1)});
    assert!(matches!(session.apply(CREATE, &params), Err(CommandError::Unavailable(_))));
}

/// Rules select the new board format in both header shapes; removing them restores the earlier
/// bytes; older formats refuse the field and the new format refuses a missing or empty record.
#[test]
fn design_rule_format_round_trips_and_refuses_mismatched_headers() {
    for mut session in [board_fixture(), routed_fixture()] {
        let original = encode_documents(session.snapshot().unwrap()).unwrap();
        let path = test_board_path(&original);
        let original_text = String::from_utf8(original[&path].clone()).unwrap();
        let rule = create(&mut session, definition("Width", "min_track_width_nm", json!({}), 100_000));
        let documents = encode_documents(session.snapshot().unwrap()).unwrap();
        let text = String::from_utf8(documents[&path].clone()).unwrap();
        assert!(text.contains("\"format\": \"pcbcraft-board/42\""), "{text}");
        assert!(text.contains("\"design_rules\": {\"format\":\"pcbcraft-design-rules/1\",\"rules\":[\n    {"), "{text}");
        assert_eq!(reopen(&session)[0].id, rule);
        let old_format = original_text.lines().find(|line| line.contains("\"format\"")).unwrap().to_owned();
        let refuse = |text: String| {
            let mut changed = documents.clone();
            changed.insert(path.clone(), text.into_bytes());
            decode_documents(&changed).unwrap_err()
        };
        // The earlier header with the new field, and the new header without the field.
        assert!(refuse(text.replacen("\"format\": \"pcbcraft-board/42\"", old_format.trim().trim_end_matches(','), 1)).contains("design rules"));
        let record_start = text.find("  \"design_rules\"").unwrap();
        let record_end = record_start + text[record_start..].find("]},\n").unwrap() + 4;
        let without = format!("{}{}", &text[..record_start], &text[record_end..]);
        assert!(refuse(without).contains("design rules"));
        // An empty list, an unknown record format and an unknown field in a saved rule.
        let rule_line = text.lines().find(|line| line.contains(&rule.to_string()) && line.contains("\"kind\"")).unwrap();
        assert!(!refuse(text.replace(&format!("{rule_line}\n"), "")).is_empty());
        assert!(!refuse(text.replace("pcbcraft-design-rules/1", "pcbcraft-design-rules/2")).is_empty());
        assert!(!refuse(text.replace("\"priority\":0", "\"priority\":0,\"layer\":1")).is_empty());
        edit(&mut session, REMOVE, json!({"rule":rule})).unwrap();
        assert_eq!(original, encode_documents(session.snapshot().unwrap()).unwrap());
    }
}

/// A read-only session may inspect rules but not edit them.
#[test]
fn read_only_sessions_inspect_but_do_not_edit_rules() {
    let mut author = board_fixture();
    create(&mut author, definition("Clearance", "clearance_nm", json!({}), 150_000));
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(author.snapshot().unwrap());
    let board = board_id(&reader);
    assert_eq!(reader.execute(INSPECT, &json!({"board":board})).unwrap()["rules"], inspect(&mut author));
    let params = json!({"board":board,"expected_revision":reader.revision(),"definition":definition("B","clearance_nm",json!({}),1)});
    assert!(matches!(reader.apply(CREATE, &params), Err(CommandError::OutOfScope { .. })));
}
