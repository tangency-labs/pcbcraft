use super::*;

mod named_sets;
use crate::{
    board::track::tests::routed_fixture,
    persistence::{CURRENT_PROJECT_FORMAT, ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
};

/// A schematic project with one empty board, built only through shared commands.
fn board_fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
}

/// The board's UUID, as GUI and agents read it from inspection.
fn board_id(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

/// Submit an edit with the current revision, as GUI and agents do.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// Create a net class through its shared command and return its identity.
fn class(session: &mut Session, name: &str) -> Uuid {
    edit(session, crate::net_classes::CREATE, json!({"name":name,"rules":{}})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// A complete definition; callers change single fields.
fn definition(name: &str, kind: &str, scope: Value, value_nm: i64) -> Value {
    json!({"name":name,"kind":kind,"scope":scope,"value_nm":value_nm,"priority":0,"enabled":{"live":true,"full":true}})
}

/// The project's rules.
fn rules(session: &Session) -> Vec<Rule> {
    owned(session.project().unwrap())
}

/// Owned copies of a project's rules, for comparison.
fn owned(project: &Project) -> Vec<Rule> {
    project.design_rules().iter().map(|rule| Rule::clone(rule)).collect()
}

/// Create a rule and return the identity it was given.
fn create(session: &mut Session, definition: Value) -> Uuid {
    let before: Vec<_> = rules(session).iter().map(|rule| rule.id).collect();
    edit(session, CREATE, json!({"definition":definition})).unwrap();
    rules(session).iter().find(|rule| !before.contains(&rule.id)).unwrap().id
}

/// Project metadata that must not travel with a clipboard selection or reusable block.
pub(crate) fn add_scoped_rules(session: &mut Session) {
    let board = board_id(session);
    edit(session, CREATE, json!({"definition":{"name":"Source only","values":{"clearance_nm":300000}}})).unwrap();
    let class = class(session, "Clipboard class");
    create(session, definition("Board clearance", "clearance_nm", json!({"boards":[board]}), 150_000));
    create(session, definition("Class clearance", "clearance_nm", json!({"net_classes":[class]}), 200_000));
    add_project_rule(session);
}

/// A valid rule even in a fragment with no board or class catalog.
pub(crate) fn add_project_rule(session: &mut Session) {
    create(session, definition("Project clearance", "clearance_nm", json!({}), 100_000));
}

/// The rules as reported by the shared read command.
fn inspect(session: &mut Session) -> Value {
    session.execute(INSPECT, &json!({})).unwrap()["rules"].clone()
}

/// Save to split documents and to a packed archive, reopen both, and return the reopened rules.
fn reopen(session: &Session) -> Vec<Rule> {
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(documents, encode_documents(reopened.clone()).unwrap());
    let archive = encode_packed(project).unwrap();
    assert_eq!(reopened.design_rules(), decode_packed(&archive).unwrap().project.design_rules());
    owned(&reopened)
}

/// The piece's done test: create, read back, update and remove project rules; ids survive save
/// and reload; live and full enabling are independent; every edit is one undo step; and a class
/// named by a rule scope cannot be removed, with the rule id in the refusal.
#[test]
fn rules_round_trip_with_stable_ids_one_undo_step_each_and_guard_their_classes() {
    let mut session = board_fixture();
    let board = board_id(&session);
    let power = class(&mut session, "Power");
    // Board- and class-scoped rules of the same kind; the class rule is the more specific one.
    let start = session.revision();
    let board_rule = create(&mut session, definition("Board clearance", "clearance_nm", json!({"boards":[board]}), 200_000));
    assert_eq!(session.revision(), start + 1);
    let class_rule = create(&mut session, definition("Power clearance", "clearance_nm", json!({"net_classes":[power]}), 400_000));
    let listed = inspect(&mut session);
    assert_eq!(listed.as_array().unwrap().len(), 2);
    let saved_rule = listed.as_array().unwrap().iter().find(|rule| rule["id"] == json!(class_rule)).unwrap();
    assert_eq!(saved_rule["revision"], 1);
    assert_eq!(saved_rule["scope"], json!({"net_classes":[power]}));
    assert_eq!(saved_rule["value_nm"], 400_000);
    let saved = rules(&session);
    assert_eq!(saved.iter().find(|rule| rule.id == board_rule).unwrap().scope.level(), Level::Board);
    assert_eq!(saved.iter().find(|rule| rule.id == class_rule).unwrap().scope.level(), Level::Class);
    assert_eq!(Scope::default().level(), Level::Project);
    assert_eq!(reopen(&session), saved);

    // Disabling the live check leaves the full check on; the identity stays and the revision rises.
    let before_update = session.snapshot().unwrap();
    let mut disabled = definition("Power clearance", "clearance_nm", json!({"net_classes":[power]}), 400_000);
    disabled["enabled"]["live"] = json!(false);
    let revision = session.revision();
    edit(&mut session, UPDATE, json!({"rule":class_rule,"definition":disabled})).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let updated = rules(&session).into_iter().find(|rule| rule.id == class_rule).unwrap();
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
        let mut params = json!({"class":power});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let error = edit(&mut session, crate::net_classes::REMOVE, params).unwrap_err().to_string();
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
    edit(&mut session, crate::net_classes::REMOVE, json!({"class":power})).unwrap();
    assert_eq!(reopen(&session).iter().map(|rule| rule.id).collect::<Vec<_>>(), vec![board_rule]);
}

/// Each refusal leaves the project untouched; each bound has a last accepted and a first refused case.
#[test]
fn invalid_stale_and_unknown_requests_change_nothing() {
    let mut session = board_fixture();
    let board = board_id(&session);
    let power = class(&mut session, "Power");
    let rule = create(&mut session, definition("Edge", "edge_clearance_nm", json!({}), 0));
    let (_, max) = Property::ClearanceNm.range();
    let (min_via, _) = Property::MinViaDrillNm.range();
    // Last accepted values at each end of the supported ranges, and every scope term together.
    for good in [
        definition("Edge", "clearance_nm", json!({}), 0),
        definition("Edge", "clearance_nm", json!({}), max),
        definition("Edge", "min_via_drill_nm", json!({}), min_via),
        definition("Edge", "clearance_nm", json!({"boards":[board],"net_classes":[power]}), 1),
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
    // First refused values, unknown objects and fields, and malformed scopes.
    for bad in [
        definition("Edge", "clearance_nm", json!({}), -1),
        definition("Edge", "clearance_nm", json!({}), max + 1),
        definition("Edge", "min_via_drill_nm", json!({}), min_via - 1),
        definition("Edge", "clearance_nm", json!({"net_classes":[Uuid::from_u128(7)]}), 1),
        definition("Edge", "clearance_nm", json!({"net_classes":[]}), 1),
        definition("Edge", "clearance_nm", json!({"net_classes":[power, power]}), 1),
        definition("Edge", "clearance_nm", json!({"boards":[Uuid::from_u128(3)]}), 1),
        definition("Edge", "clearance_nm", json!({"boards":[]}), 1),
        definition("Edge", "clearance_nm", json!({"boards":[board, board]}), 1),
        definition("", "clearance_nm", json!({}), 1),
        definition("Edge", "creepage_nm", json!({}), 1),
        unknown_field,
        unknown_scope,
        negative_priority,
    ] {
        let update = edit(&mut session, UPDATE, json!({"rule":rule,"definition":bad.clone()}));
        assert!(matches!(update, Err(CommandError::InvalidParams(_))), "{bad}");
        let create = edit(&mut session, CREATE, json!({"definition":bad.clone()}));
        assert!(matches!(create, Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
    }
    let good = definition("Edge", "clearance_nm", json!({}), 5);
    // A stale revision, an unknown rule and a board parameter (rules are project-owned) are refused.
    let stale = json!({"expected_revision":session.revision() - 1,"rule":rule,"definition":good});
    assert!(matches!(session.apply(UPDATE, &stale), Err(CommandError::StaleRevision { .. })));
    assert!(matches!(edit(&mut session, UPDATE, json!({"rule":Uuid::from_u128(9),"definition":good})), Err(CommandError::NotFound(_))));
    assert!(matches!(edit(&mut session, REMOVE, json!({"rule":Uuid::from_u128(9)})), Err(CommandError::NotFound(_))));
    assert!(matches!(edit(&mut session, REMOVE, json!({"board":board,"rule":rule})), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
}

/// Class rules belong to the project, so they are authored and saved before any board exists;
/// a board scope then names no board and is refused.
#[test]
fn class_rules_need_no_board() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    assert!(session.project().unwrap().board_target().is_none());
    let power = class(&mut session, "Power");
    let rule = create(&mut session, definition("Power width", "min_track_width_nm", json!({"net_classes":[power]}), 300_000));
    assert_eq!(reopen(&session).iter().map(|rule| rule.id).collect::<Vec<_>>(), vec![rule]);
    let board_scope = definition("Board", "clearance_nm", json!({"boards":[Uuid::from_u128(1)]}), 1);
    let saved = session.snapshot().unwrap();
    assert!(matches!(edit(&mut session, CREATE, json!({"definition":board_scope})), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
}

/// Rules are an optional record of the current project format: adding one changes only the
/// entry point, removing it restores the earlier bytes, earlier headers refuse the record, and
/// an empty or unknown record is refused.
#[test]
fn design_rule_record_round_trips_and_refuses_earlier_headers() {
    for mut session in [board_fixture(), routed_fixture()] {
        let original = encode_documents(session.snapshot().unwrap()).unwrap();
        let original_text = String::from_utf8(original[ENTRY_POINT].clone()).unwrap();
        let rule = create(&mut session, definition("Width", "min_track_width_nm", json!({}), 100_000));
        let documents = encode_documents(session.snapshot().unwrap()).unwrap();
        // Only the project document changes.
        assert!(documents.iter().all(|(path, bytes)| path == ENTRY_POINT || original.get(path) == Some(bytes)));
        let text = String::from_utf8(documents[ENTRY_POINT].clone()).unwrap();
        assert_eq!(format_of(&original), CURRENT_PROJECT_FORMAT);
        assert_eq!(format_of(&documents), CURRENT_PROJECT_FORMAT);
        assert!(!original_text.contains("design_rules"), "{original_text}");
        assert!(text.contains("\"design_rules\": {\"format\":\"pcbcraft-design-rules/1\",\"rules\":[\n    {"), "{text}");
        // Geometry checks measure exactly the bytes the writer adds for the record.
        let entry = crate::persistence::design_rules_entry(&session.project().unwrap().design_rules).unwrap();
        assert!(text.contains(&entry), "{text}");
        assert_eq!(documents[ENTRY_POINT].len(), original[ENTRY_POINT].len() + entry.len());
        assert_eq!(reopen(&session)[0].id, rule);
        let refuse = |text: String| {
            let mut changed = documents.clone();
            changed.insert(ENTRY_POINT.to_owned(), text.into_bytes());
            decode_documents(&changed).unwrap_err()
        };
        // An earlier header with the record, and the current header without it (the record is optional).
        let current = format!("\"format\": \"{CURRENT_PROJECT_FORMAT}\"");
        assert!(refuse(text.replacen(&current, "\"format\": \"pcbcraft-project/56\"", 1)).contains("design_rules"));
        let record_start = text.find("  \"design_rules\"").unwrap();
        let record_end = record_start + text[record_start..].find("]},\n").unwrap() + 4;
        let mut without = documents.clone();
        without.insert(ENTRY_POINT.to_owned(), format!("{}{}", &text[..record_start], &text[record_end..]).into_bytes());
        assert_eq!(encode_documents(decode_documents(&without).unwrap()).unwrap(), original);
        // An empty list, an unknown record format and an unknown field in a saved rule.
        let rule_line = text.lines().find(|line| line.contains(&rule.to_string()) && line.contains("\"kind\"")).unwrap();
        assert!(!refuse(text.replace(&format!("{rule_line}\n"), "")).is_empty());
        assert!(!refuse(text.replace("pcbcraft-design-rules/1", "pcbcraft-design-rules/2")).is_empty());
        assert!(!refuse(text.replace("\"priority\":0", "\"priority\":0,\"layer\":1")).is_empty());
        edit(&mut session, REMOVE, json!({"rule":rule})).unwrap();
        assert_eq!(original, encode_documents(session.snapshot().unwrap()).unwrap());
    }
}

fn rules_with_variant() -> Session {
    let mut session = board_fixture();
    let id = crate::fresh_id().unwrap();
    edit(&mut session, "project.create_variant", json!({"variant":id,"name":"Lite"})).unwrap();
    add_project_rule(&mut session);
    session
}

#[test]
fn rules_survive_reopening_an_assembly_variant_project() {
    let session = rules_with_variant();
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    assert_eq!(format_of(&documents), crate::persistence::VARIANT_PROJECT_FORMAT);
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(reopened.assembly_variants(), project.assembly_variants());
    assert_eq!(reopened.design_rules(), project.design_rules());
    assert_eq!(encode_documents(reopened).unwrap(), documents);
}

#[test]
fn rules_survive_new_from_template_with_assembly_variants() {
    let template = rules_with_variant().snapshot().unwrap();
    let before = encode_documents(template.clone()).unwrap();
    let copy = crate::persistence::start_from_template(&template, "Copy", &crate::parameters::Parameters::new()).unwrap();
    assert_ne!(copy.id(), template.id());
    let reopened = decode_documents(&encode_documents(copy).unwrap()).unwrap();
    assert_eq!(reopened.assembly_variants(), template.assembly_variants());
    assert_eq!(reopened.design_rules(), template.design_rules());
    assert_eq!(encode_documents(template).unwrap(), before);
}

/// The project format of saved documents.
fn format_of(documents: &crate::persistence::Documents) -> String {
    serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap()["format"].as_str().unwrap().to_owned()
}

/// Add one rule to a session with other optional records, and check that the current format
/// keeps every one: only the entry point changes, the bytes are stable on re-encode and in the
/// packed archive, an earlier header refuses the record, and removing the rule from the reopened
/// project, or from the session, saves the earlier bytes again. Other modules call this from
/// their own record fixtures.
pub(crate) fn rules_ride_along(session: &mut Session) {
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&before), CURRENT_PROJECT_FORMAT);
    let rule = create(session, definition("Ride along", "clearance_nm", json!({}), 100_000));
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&documents), CURRENT_PROJECT_FORMAT);
    let mut earlier = documents.clone();
    let mut entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    entry["format"] = json!("pcbcraft-project/56");
    earlier.insert(ENTRY_POINT.to_owned(), serde_json::to_vec(&entry).unwrap());
    assert!(decode_documents(&earlier).unwrap_err().contains("design_rules"));
    assert!(documents.iter().all(|(path, bytes)| path == ENTRY_POINT || before.get(path) == Some(bytes)));
    assert_eq!(before.keys().collect::<Vec<_>>(), documents.keys().collect::<Vec<_>>());
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), documents);
    let archive = encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_packed(&archive).unwrap().project).unwrap(), documents);
    let mut fresh = Session { libraries: session.libraries.clone(), ..Default::default() };
    fresh.open_snapshot(reopened);
    edit(&mut fresh, REMOVE, json!({"rule":rule})).unwrap();
    assert_eq!(encode_documents(fresh.snapshot().unwrap()).unwrap(), before);
    edit(session, REMOVE, json!({"rule":rule})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A project from before folder storage (the legacy board fixture of the designator-lock tests)
/// adopts it on its first rule, so the project saves; Undo removes the rule and the project
/// still saves and reopens.
#[test]
fn the_first_rule_adopts_storage_in_a_historical_project() {
    let session = board_fixture();
    let mut historical = Project::clone(&crate::persistence::diagnostic_snapshot(session.snapshot().unwrap()));
    historical.layout = None;
    historical.numeric_id_high_water = None;
    Arc::make_mut(&mut historical.board).ownership = crate::board::identity::Ownership::Legacy;
    let historical_documents = crate::persistence::historical_documents(Arc::new(historical), "pcbcraft-project/6");
    assert_eq!(format_of(&historical_documents), "pcbcraft-project/6");
    let mut session = Session::default();
    session.open_snapshot(decode_documents(&historical_documents).unwrap());
    let before = session.snapshot().unwrap();
    assert!(before.layout.is_none() && before.numeric_id_high_water.is_none() && !before.has_sheet_occurrences());
    let revision = session.revision();
    let board = board_id(&session);
    let rule = create(&mut session, definition(&board.to_string(), "clearance_nm", json!({"boards":[board]}), 150_000));
    assert_eq!(session.revision(), revision + 1);
    let adopted = session.snapshot().unwrap();
    assert!(adopted.layout.is_some() && adopted.numeric_id_high_water.is_some() && adopted.has_sheet_occurrences());
    let documents = encode_documents(adopted.clone()).unwrap();
    let copy = crate::persistence::start_from_template(&adopted, "Copy", &crate::parameters::Parameters::new()).unwrap();
    let copied_board = copy.board_target().unwrap().board;
    assert_ne!(copied_board, board);
    let mut expected = owned(&adopted);
    expected[0].scope.boards = Some(vec![copied_board]);
    let reopened = decode_documents(&encode_documents(copy).unwrap()).unwrap();
    assert_eq!(owned(&reopened), expected);
    assert_eq!(encode_documents(adopted).unwrap(), documents);
    assert_eq!(format_of(&documents), CURRENT_PROJECT_FORMAT);
    assert_eq!(reopen(&session).iter().map(|rule| rule.id).collect::<Vec<_>>(), vec![rule]);
    session.apply("edit.undo", &Value::Null).unwrap();
    let restored = session.snapshot().unwrap();
    assert!(restored.design_rules().is_empty());
    crate::assert_same_content(&before, &restored);
    let saved = encode_documents(restored).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);
}

/// One owner per kind; specialist targets must not become scalar design-rule fields.
#[test]
fn kinds_have_unique_owners_and_discovery_does_not_edit_or_evaluate() {
    let mut author = Session::default();
    author.apply("project.new", &json!({})).unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(author.snapshot().unwrap());
    let before = reader.revision();
    let reply = reader.execute(KINDS, &json!({})).unwrap();
    assert_eq!(reply["format"], "pcbcraft-rule-kinds/1");
    assert_eq!(reply["evaluation"], "not_evaluated");
    assert_eq!(reply["revision"], before);
    let mut owners = std::collections::BTreeMap::new();
    for row in reply["kinds"].as_array().unwrap() {
        let kind = row["kind"].as_str().unwrap();
        let owner = row["owner"].as_str().unwrap();
        assert!(owners.insert(kind, owner).is_none(), "duplicate {kind}");
        let expected = match owner {
            "design_rule" => json!(CREATE),
            "matching_group" => json!(crate::board::matching_groups::CREATE),
            "electrical_intent" if matches!(kind, "working_voltage" | "maximum_continuous_current" | "allowed_temperature_rise") => {
                json!(crate::nets::intent::SET)
            }
            "electrical_intent" | "routing_policy" | "pair_class" => Value::Null,
            _ => panic!("unknown owner for {kind}"),
        };
        assert_eq!(row.get("authoring_command"), Some(&expected));
        if owner == "design_rule" {
            let targets = if kind == "clearance_nm" {
                json!(["project", "board", "net_class", "net", "class_pair"])
            } else {
                json!(["project", "board", "net_class", "net"])
            };
            assert_eq!(row["targets"], targets);
        } else if owner == "electrical_intent" && !expected.is_null() {
            assert_eq!(row["targets"], json!(["net", "net_class"]));
            let unit = match kind {
                "working_voltage" => "V",
                "maximum_continuous_current" => "A",
                "allowed_temperature_rise" => "K",
                _ => panic!("unexpected authored electrical_intent kind {kind}"),
            };
            assert_eq!(row["unit"], unit);
        }
        if let Some(command) = expected.as_str() {
            assert!(crate::command(command).is_some());
        }
    }
    for property in RULE_KINDS {
        assert_eq!(owners.remove(property.as_str()), Some("design_rule"));
    }
    // Plated drill and slot limits are not rule kinds, so discovery does not offer them.
    for property in Property::ALL.into_iter().filter(|property| !RULE_KINDS.contains(property)) {
        assert!(!owners.contains_key(property.as_str()), "{}", property.as_str());
    }
    for (owner, kinds) in [
        ("matching_group", &["tolerance", "max_pair_skew_nm"][..]),
        ("electrical_intent", &["working_voltage", "maximum_continuous_current", "allowed_temperature_rise"]),
        ("electrical_intent", &["impedance_target", "impedance_tolerance", "max_length_nm", "max_delay_ps"]),
        ("routing_policy", &["allowed_layers", "allowed_vias", "reference_net"]),
        ("pair_class", &["pair_gap_nm", "pair_width_nm", "max_uncoupled_length_nm", "max_skew_nm"]),
    ] {
        for kind in kinds {
            assert_eq!(owners.remove(kind), Some(owner), "{kind}");
        }
    }
    assert!(owners.is_empty());
    assert!(reader.execute(KINDS, &json!({"kind":"clearance_nm"})).is_err());
    assert_eq!(reader.execute(KINDS, &json!({})).unwrap(), reply);
    assert_eq!(reader.revision(), before);
}

/// A read-only session may inspect rules but not edit them.
#[test]
fn read_only_sessions_inspect_but_do_not_edit_rules() {
    let mut author = board_fixture();
    create(&mut author, definition("Clearance", "clearance_nm", json!({}), 150_000));
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(author.snapshot().unwrap());
    assert_eq!(reader.execute(INSPECT, &json!({})).unwrap()["rules"], inspect(&mut author));
    let params = json!({"expected_revision":reader.revision(),"definition":definition("B","clearance_nm",json!({}),1)});
    assert!(matches!(reader.apply(CREATE, &params), Err(CommandError::OutOfScope { .. })));
}

/// A rule with every scope term at its id limit, built directly: geometry checks measure rules
/// without checking their scopes against the project's catalogs.
fn wide_rule(id: u128) -> Arc<Rule> {
    let ids: Vec<Uuid> = (1..=MAX_SCOPE_IDS as u128).map(Uuid::from_u128).collect();
    let scope = Scope { boards: Some(ids.clone()), net_classes: Some(ids.clone()), nets: Some(ids), class_pair: None };
    let enabled = Enabled { live: true, full: true };
    let draft = Draft { name: "Wide".into(), kind: Property::ClearanceNm, scope, value_nm: Some(0), rule_set: None, priority: 0, enabled };
    Arc::new(Rule::from_draft(Uuid::from_u128(id), 1, draft))
}

/// A catalog of inline rules without named sets, built directly for byte-limit checks.
fn rule_catalog(rules: impl IntoIterator<Item = Arc<Rule>>) -> Arc<Catalog> {
    Arc::new(Catalog { rules: rules.into_iter().collect(), sets: Vec::new() })
}

/// Disposable geometry checks leave rules out of their encoding, so a net the temporary registry
/// lacks refuses nothing, but they still count the rules' saved bytes: a candidate whose rules
/// would overflow `project.json` is refused before publication, as the full encoding refuses it.
#[test]
fn geometry_checks_count_saved_rule_bytes_against_the_document_limits() {
    let project = Project::clone(&board_fixture().snapshot().unwrap());
    let mut small = project.clone();
    small.design_rules = rule_catalog([wide_rule(1)]);
    assert!(crate::clipboard::validate_candidate(small).is_ok());
    let mut large = project;
    large.design_rules = rule_catalog((1..=MAX_RULES as u128).map(wide_rule));
    assert!(crate::persistence::design_rules_entry(&large.design_rules).unwrap().len() > crate::persistence::MAX_DOCUMENT_BYTES);
    let error = crate::clipboard::validate_candidate(large).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if crate::limits::reports_document_overflow(message)), "{error:?}");
}

/// A valid project-wide rule; `id` also numbers its name.
fn project_rule(id: u128) -> Arc<Rule> {
    let enabled = Enabled { live: true, full: true };
    let draft = Draft {
        name: format!("Project clearance {id:04}"),
        kind: Property::ClearanceNm,
        scope: Scope::default(),
        value_nm: Some(100_000),
        rule_set: None,
        priority: 0,
        enabled,
    };
    Arc::new(Rule::from_draft(Uuid::from_u128(id), 1, draft))
}

/// The writer retries an expanded membership encoding once with compact memberships when a byte
/// limit is exceeded, and geometry checks give the omitted rule bytes the same retry. In a
/// schematic project whose expanded `project.json` is one byte under the limit, the most rules
/// that fit beside compact memberships are accepted, as Save accepts them; one more is refused.
/// When the encoder has already restarted with compact memberships on its own, no second encoding runs.
#[test]
fn geometry_checks_retry_compact_memberships_with_the_saved_rule_bytes() {
    use crate::{
        persistence::{DocumentsEncoder, MAX_DOCUMENT_BYTES, design_rules_entry},
        schematic::{GRID_NM, fields::Field},
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let spacing = 12 * GRID_NM;
    for index in 0..MAX_DOCUMENT_BYTES.div_ceil(64 * 2048) {
        edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":(index % 64) as i64 * spacing,"y_nm":(index / 64) as i64 * spacing})).unwrap();
    }
    for index in 0..4 {
        edit(&mut session, crate::part_groups::CREATE, json!({"name":format!("Group {index}")})).unwrap();
    }
    let groups: Vec<Uuid> = session.project().unwrap().part_groups().groups.iter().map(|group| group.id).collect();
    let members: Vec<String> = session.project().unwrap().part_instance_addresses().take(16).collect();
    for member in &members {
        edit(&mut session, crate::part_groups::SET_GROUPS, json!({"part_instance":member,"groups":groups})).unwrap();
    }
    let mut project = Project::clone(session.project().unwrap());
    assert!(!project.prefer_compact_part_groups);
    assert_eq!(project.part_group_memberships().len(), 64);
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(Uuid::from_u128(index).to_string(), Field { name: format!("Padding {index}"), value: String::new() });
        }
    }
    let entry_len = |project: &Project| encode_documents(Arc::new(project.clone())).unwrap()[ENTRY_POINT].len();
    let mut remaining = MAX_DOCUMENT_BYTES - 1 - entry_len(&project);
    // ASCII padding grows the canonical entry point by precisely one byte per character.
    for part in Arc::make_mut(&mut project.components).values_mut() {
        for field in part.metadata.fields.values_mut() {
            let count = remaining.min(2048);
            field.value = "x".repeat(count);
            remaining -= count;
        }
    }
    assert_eq!(remaining, 0);
    assert_eq!(entry_len(&project), MAX_DOCUMENT_BYTES - 1);
    let compact = entry_len(&Project { prefer_compact_part_groups: true, ..project.clone() });
    // Compact memberships free `saved` bytes, so rules of up to `saved + 1` bytes fit beside them.
    let saved = MAX_DOCUMENT_BYTES - 1 - compact;
    let rule_list = |count: usize| rule_catalog((1..=count as u128).map(project_rule));
    assert!(design_rules_entry(&rule_list(1)).unwrap().len() <= saved + 1, "one rule must fit beside compact memberships");
    let refused = (2..=MAX_RULES).find(|&count| design_rules_entry(&rule_list(count)).unwrap().len() > saved + 1).unwrap();

    // Two more bytes make the expanded encoding overflow on its own, so the encoder restarts with
    // compact memberships by itself. That is the one restart: omitted bytes that overflow the
    // compact encoding are refused without encoding it again, so the check does exactly the work
    // of the plain encoding whether it accepts or refuses.
    let mut alone = project.clone();
    let padded = Arc::make_mut(&mut alone.components)
        .values_mut()
        .flat_map(|part| part.metadata.fields.values_mut())
        .find(|field| field.value.len() + 2 <= 2048)
        .unwrap();
    padded.value.push_str("xx");
    let alone = Arc::new(alone);
    let mut plain = DocumentsEncoder::new(alone.clone());
    let plain_documents = loop {
        if let Some(documents) = plain.step(256).unwrap() {
            break documents;
        }
    };
    assert_eq!(plain_documents[ENTRY_POINT].len(), compact + 2);
    let headroom = MAX_DOCUMENT_BYTES - (compact + 2);
    for (omitted, fits) in [(headroom, true), (headroom + 1, false)] {
        let mut checked = DocumentsEncoder::new(alone.clone());
        let result = checked.finish_with_omitted_entry_bytes(omitted);
        assert_eq!(checked.work_done(), plain.work_done(), "{omitted} omitted bytes");
        match result {
            Ok(documents) => assert!(fits && documents == plain_documents, "{omitted} omitted bytes"),
            Err(error) => assert!(!fits && crate::limits::reports_document_overflow(&error), "{error}"),
        }
    }

    let mut fits = project.clone();
    fits.design_rules = rule_list(refused - 1);
    // More than one byte of rules overflows the expanded encoding, so only the retry accepts it.
    assert!(design_rules_entry(&fits.design_rules).unwrap().len() > 1);
    let written = encode_documents(Arc::new(fits.clone())).unwrap();
    assert!(String::from_utf8_lossy(&written[ENTRY_POINT]).contains("\"compact_part_group_memberships\""));
    let accepted = crate::clipboard::validate_candidate(fits).unwrap();
    assert!(!accepted.prefer_compact_part_groups);
    assert_eq!(accepted.design_rules().len(), refused - 1);

    let mut over = project;
    over.design_rules = rule_list(refused);
    assert!(crate::limits::reports_document_overflow(&encode_documents(Arc::new(over.clone())).unwrap_err()));
    let error = crate::clipboard::validate_candidate(over).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if crate::limits::reports_document_overflow(message)), "{error:?}");
}

/// Omitted bytes meet the writer's per-document and folder-total limits at their exact boundaries.
#[test]
fn omitted_entry_bytes_meet_the_exact_document_limits() {
    use crate::persistence::{Documents, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES, check_omitted_entry_bytes};
    let mut documents = Documents::new();
    documents.insert(ENTRY_POINT.to_owned(), vec![b' '; MAX_DOCUMENT_BYTES - 10]);
    assert!(check_omitted_entry_bytes(&documents, 10).is_ok());
    let overflow = check_omitted_entry_bytes(&documents, 11).unwrap_err();
    assert!(overflow.contains(ENTRY_POINT) && crate::limits::reports_document_overflow(&overflow), "{overflow}");
    documents.insert(ENTRY_POINT.to_owned(), vec![b' '; 10]);
    let mut rest = MAX_DOCUMENTS_BYTES - 10 - 5;
    while rest > 0 {
        let size = rest.min(MAX_DOCUMENT_BYTES);
        documents.insert(format!("sheets/{rest}.json"), vec![b' '; size]);
        rest -= size;
    }
    assert!(check_omitted_entry_bytes(&documents, 5).is_ok());
    assert!(check_omitted_entry_bytes(&documents, 6).unwrap_err().contains("total size limit"));
}

/// Null scope terms, positional arrays and object kinds are refused on create, update, parameter
/// checking and native decode without mutating the project or weakening class guards.
#[test]
fn explicit_null_selectors_and_positional_arrays_are_refused() {
    let mut session = board_fixture();
    let board = board_id(&session);
    let power = class(&mut session, "Power");
    let rule = create(&mut session, definition("Power clearance", "clearance_nm", json!({"boards":[board],"net_classes":[power]}), 400_000));
    let saved = session.snapshot().unwrap();
    let create_cmd = crate::command(CREATE).unwrap();
    let update_cmd = crate::command(UPDATE).unwrap();

    let mut bad_definitions = vec![
        definition("Null boards", "clearance_nm", json!({"boards":null}), 100_000),
        definition("Null classes", "clearance_nm", json!({"net_classes":null}), 100_000),
        definition("Null both", "clearance_nm", json!({"boards":null,"net_classes":null}), 100_000),
        definition("Board with null classes", "clearance_nm", json!({"boards":[board],"net_classes":null}), 100_000),
        definition("Null boards with class", "clearance_nm", json!({"boards":null,"net_classes":[power]}), 100_000),
        json!(["Positional draft", "clearance_nm", {}, 100_000, 0, {"live":true,"full":true}]),
        definition("Positional scope nulls", "clearance_nm", json!([null, null]), 100_000),
        definition("Positional scope board", "clearance_nm", json!([[board], null]), 100_000),
        definition("Positional scope class", "clearance_nm", json!([null, [power]]), 100_000),
        definition("Positional scope both", "clearance_nm", json!([[board], [power]]), 100_000),
    ];
    let mut array_enabled = definition("Positional enabled", "clearance_nm", json!({}), 100_000);
    array_enabled["enabled"] = json!([true, false]);
    bad_definitions.push(array_enabled);
    let mut object_kind = definition("Object kind", "clearance_nm", json!({}), 100_000);
    object_kind["kind"] = json!({"clearance_nm":null});
    bad_definitions.push(object_kind);

    for bad in bad_definitions {
        let create_params = json!({"expected_revision":session.revision(),"definition":bad});
        assert!(matches!(crate::check_params(create_cmd, &create_params), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(matches!(session.apply(CREATE, &create_params), Err(CommandError::InvalidParams(_))), "{bad}");
        let update_params = json!({"expected_revision":session.revision(),"rule":rule,"definition":bad});
        assert!(matches!(crate::check_params(update_cmd, &update_params), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(matches!(session.apply(UPDATE, &update_params), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
    }
    // The failed null-class update left the class reference and removal guard intact.
    assert!(edit(&mut session, crate::net_classes::REMOVE, json!({"class":power})).unwrap_err().to_string().contains(&rule.to_string()));
    assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));

    // Native project decoding refuses explicit nulls and positional arrays for record, rule, scope and enabled.
    let documents = encode_documents(saved).unwrap();
    let entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    let refuse_entry = |mutated: Value| {
        let mut changed = documents.clone();
        changed.insert(ENTRY_POINT.to_owned(), serde_json::to_vec(&mutated).unwrap());
        assert!(!decode_documents(&changed).unwrap_err().is_empty());
    };
    for bad_scope in [
        json!({"nets":null}),
        json!({"nets":[Uuid::from_u128(9)]}),
        json!({"boards":null}),
        json!({"net_classes":null}),
        json!({"boards":[board],"net_classes":null}),
        json!({"boards":null,"net_classes":[power]}),
        json!([null, null]),
        json!([[board], [power]]),
    ] {
        let mut mutated = entry.clone();
        mutated["design_rules"]["rules"][0]["scope"] = bad_scope;
        refuse_entry(mutated);
    }
    let mut bad_kind = entry.clone();
    bad_kind["design_rules"]["rules"][0]["kind"] = json!({"clearance_nm":null});
    refuse_entry(bad_kind);

    let mut bad_enabled = entry.clone();
    bad_enabled["design_rules"]["rules"][0]["enabled"] = json!([true, false]);
    refuse_entry(bad_enabled);

    let mut bad_rule = entry.clone();
    bad_rule["design_rules"]["rules"][0] = json!([rule, 1, "Positional", "clearance_nm", {}, 100_000, 0, {"live":true,"full":true}]);
    refuse_entry(bad_rule);

    let mut bad_record = entry.clone();
    bad_record["design_rules"] = json!([FORMAT, entry["design_rules"]["rules"]]);
    refuse_entry(bad_record);
}

/// Discovery, committed contract schemas and parameter checks agree on scope-set bounds and
/// per-kind value ranges, including last accepted and first refused values for every kind.
#[test]
fn discovery_schema_and_param_checks_match_every_kind_and_scope_bound() {
    fn published_kinds(cmd: &crate::Command) -> Vec<Value> {
        let schema = crate::command_api::contract_of(&cmd.to_json());
        schema["params"]["properties"]["definition"]["properties"]["kind"]["enum"].as_array().unwrap().clone()
    }

    let mut session = board_fixture();
    let rule = create(&mut session, definition("Range check", "clearance_nm", json!({}), 0));
    let create_cmd = crate::command(CREATE).unwrap();
    let update_cmd = crate::command(UPDATE).unwrap();
    let snapshot: Value = serde_json::from_str(include_str!("../../../../docs/schemas/command-contracts.json")).unwrap();

    assert_eq!(snapshot["commands"][INSPECT]["params"]["properties"]["resolve"], query_schema());
    for (cmd_id, cmd) in [(CREATE, create_cmd), (UPDATE, update_cmd)] {
        let contract = crate::command_api::contract_of(&cmd.to_json());
        let published = &contract["params"]["properties"]["definition"];
        assert_eq!(query_schema()["properties"]["kind"], published["properties"]["kind"]);
        let committed = &snapshot["commands"][cmd_id]["params"]["properties"]["definition"];
        assert_eq!(published, &draft_schema());
        assert_eq!(published, committed);
        for term in ["boards", "net_classes", "nets"] {
            for schema in [&published["properties"]["scope"]["properties"][term], &committed["properties"]["scope"]["properties"][term]] {
                assert_eq!(schema["minItems"], json!(1));
                assert_eq!(schema["maxItems"], json!(MAX_SCOPE_IDS));
                assert_eq!(schema["uniqueItems"], json!(true));
            }
        }
        let all_of = published["allOf"].as_array().unwrap();
        // One range per kind, then the named-set and class-pair conditions.
        assert_eq!(all_of.len(), RULE_KINDS.len() + 2);
        for property in RULE_KINDS {
            let (min, max) = property.range();
            let entry = all_of.iter().find(|item| item["if"]["properties"]["kind"]["const"] == json!(property.as_str())).unwrap();
            assert_eq!(entry["if"]["required"], json!(["kind"]));
            assert_eq!(entry["then"]["properties"]["value_nm"]["minimum"], json!(min));
            assert_eq!(entry["then"]["properties"]["value_nm"]["maximum"], json!(max));
        }
    }

    // Net-class properties outside the rule vocabulary are refused as kinds, whatever the value.
    for property in Property::ALL.into_iter().filter(|property| !RULE_KINDS.contains(property)) {
        let kind = property.as_str();
        assert!(!published_kinds(create_cmd).contains(&json!(kind)), "{kind}");
        let saved = session.snapshot().unwrap();
        let bad = definition("Plated", kind, json!({}), property.range().1);
        let create_params = json!({"expected_revision":session.revision(),"definition":bad});
        assert!(matches!(crate::check_params(create_cmd, &create_params), Err(CommandError::InvalidParams(_))), "{kind}");
        assert!(matches!(edit(&mut session, CREATE, json!({"definition":bad})), Err(CommandError::InvalidParams(_))), "{kind}");
        assert!(matches!(edit(&mut session, UPDATE, json!({"rule":rule,"definition":bad})), Err(CommandError::InvalidParams(_))), "{kind}");
        assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
    }

    // Exercise exact min/max boundaries and first out-of-range values for every rule kind.
    for property in RULE_KINDS {
        let (min, max) = property.range();
        let kind = property.as_str();
        for accepted in [min, max] {
            let good = definition("Bound", kind, json!({}), accepted);
            assert!(crate::check_params(create_cmd, &json!({"expected_revision":session.revision(),"definition":good})).is_ok(), "{kind}={accepted}");
            edit(&mut session, UPDATE, json!({"rule":rule,"definition":good})).unwrap();
        }
        let saved = session.snapshot().unwrap();
        for rejected in [min - 1, max + 1] {
            let bad = definition("Bound", kind, json!({}), rejected);
            let create_params = json!({"expected_revision":session.revision(),"definition":bad});
            let update_params = json!({"rule":rule,"definition":bad});
            assert!(matches!(crate::check_params(create_cmd, &create_params), Err(CommandError::InvalidParams(_))), "{kind}={rejected}");
            assert!(matches!(edit(&mut session, CREATE, json!({"definition":bad})), Err(CommandError::InvalidParams(_))), "{kind}={rejected}");
            assert!(matches!(edit(&mut session, UPDATE, update_params), Err(CommandError::InvalidParams(_))), "{kind}={rejected}");
            assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
        }
    }

    // Exercise scope-set cardinality boundaries (0, 1, MAX_SCOPE_IDS, MAX_SCOPE_IDS + 1) and duplicates.
    let one: Vec<Uuid> = vec![Uuid::from_u128(1)];
    let at_limit: Vec<Uuid> = (1..=MAX_SCOPE_IDS as u128).map(Uuid::from_u128).collect();
    let over_limit: Vec<Uuid> = (1..=(MAX_SCOPE_IDS as u128 + 1)).map(Uuid::from_u128).collect();
    let duplicate = vec![Uuid::from_u128(1), Uuid::from_u128(1)];
    for term in ["boards", "net_classes", "nets"] {
        for accepted in [&one, &at_limit] {
            let params = json!({"expected_revision":session.revision(),"definition":definition("Scope", "clearance_nm", json!({term:accepted}), 0)});
            assert!(crate::check_params(create_cmd, &params).is_ok(), "{term} len={}", accepted.len());
        }
        let saved = session.snapshot().unwrap();
        for rejected in [vec![], over_limit.clone(), duplicate.clone()] {
            let bad = definition("Scope", "clearance_nm", json!({term:rejected}), 0);
            let params = json!({"expected_revision":session.revision(),"definition":bad});
            assert!(matches!(crate::check_params(create_cmd, &params), Err(CommandError::InvalidParams(_))), "{term}");
            assert!(matches!(edit(&mut session, CREATE, json!({"definition":bad})), Err(CommandError::InvalidParams(_))), "{term}");
            assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
        }
    }
}
