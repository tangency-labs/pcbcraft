use super::*;
use crate::{
    CommandError, Session,
    board::{rules::SET_RULES, track::tests::routed_fixture},
    design_rules, nets,
    persistence::{decode_documents, encode_documents},
};
use std::sync::Arc;

/// A project with one empty board, built through the shared commands.
fn empty() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
}

/// Submit an edit at the current revision.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// The project's only board.
fn board(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

/// The board's saved rules.
fn saved(session: &Session) -> Settings {
    session.project().unwrap().board.rules.clone().unwrap()
}

/// Create a class and return its ID.
fn class(session: &mut Session, name: &str, rules: Value) -> Uuid {
    let before: Vec<_> = session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
    edit(session, net_classes::CREATE, json!({"name":name,"rules":rules})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| !before.contains(&class.id)).unwrap().id
}

/// The class called `name`, which must be the only one.
fn named<'a>(session: &'a Session, name: &str) -> &'a Definition {
    let mut found = session.project().unwrap().net_classes().definitions.iter().filter(|class| class.name == name);
    let class = found.next().unwrap();
    assert!(found.next().is_none(), "{name} is not unique");
    class
}

/// Create a scoped rule.
fn rule(session: &mut Session, name: &str, scope: Value) {
    let definition = json!({"name":name,"kind":"clearance_nm","scope":scope,"value_nm":250_000,"priority":2,"enabled":{"live":false,"full":true}});
    edit(session, design_rules::CREATE, json!({"definition":definition})).unwrap();
}

/// Save board rules: `values` with optional limits beside them.
fn set_board(session: &mut Session, values: Values, extra: Value) {
    let mut params = json!({"board":board(session),"rules":values});
    for (name, value) in extra.as_object().unwrap() {
        params[name] = value.clone();
    }
    edit(session, SET_RULES, params).unwrap();
}

/// A project that uses every part of a rule set.
fn source() -> Session {
    let mut session = empty();
    let power = class(&mut session, "Power", json!({"clearance_nm":300_000,"preferred_track_width_nm":600_000}));
    let signal = class(&mut session, "Signal", json!({"max_via_drill_nm":500_000}));
    let update = json!({"class":power,"name":"Power","rules":{"clearance_nm":300_000,"preferred_track_width_nm":600_000},
        "clearance_to":{(signal.to_string()):800_000},"thermal":{"connection":"solid"}});
    edit(&mut session, net_classes::UPDATE, update).unwrap();
    let extra = json!({
        "hole_spacing":{"hole_to_hole_nm":250_000},
        "solder_mask":{"min_mask_sliver_nm":100_000},
        "parallel_runs":[
            {"classes":[power,null],"layers":"same","gap_nm":300_000,"length_nm":20_000_000},
            {"classes":[signal,power],"layers":"neighboring","gap_nm":200_000,"length_nm":5_000_000}
        ]
    });
    set_board(&mut session, Values { clearance_nm: 150_000, ..Values::default() }, extra);
    let source_board = board(&session);
    rule(&mut session, "Everywhere", json!({}));
    rule(&mut session, "Power here", json!({"boards":[source_board],"net_classes":[power, signal]}));
    session
}

/// The exported document as a client gets it.
fn export(session: &mut Session) -> Value {
    session.execute(EXPORT, &json!({"name":"Shared rules"})).unwrap()["rule_set"].clone()
}

/// Preview `document` with the given switches.
fn preview(session: &mut Session, document: &Value, options: &Value) -> Value {
    session.execute(PREVIEW, &request(document, options)).unwrap()
}

/// The parameters a preview and its import share.
fn request(document: &Value, options: &Value) -> Value {
    let mut params = options.clone();
    params["document"] = document.clone();
    params
}

/// Preview and import, as a client does, and return the preview.
fn import(session: &mut Session, document: &Value, options: Value) -> Value {
    let review = preview(session, document, &options);
    assert_eq!((&review["unresolved"], &review["errors"]), (&json!([]), &json!([])));
    let mut params = request(document, &options);
    params["acceptance"] = review["acceptance"].clone();
    edit(session, IMPORT, params).unwrap();
    review
}

/// Check that the preview and the import refuse `document` and that nothing changes. Returns the
/// preview.
fn refused(session: &mut Session, document: &Value, options: Value) -> Value {
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let review = preview(session, document, &options);
    assert!(review["acceptance"].is_null(), "{review}");
    let mut params = request(document, &options);
    params["acceptance"] = json!("0".repeat(64));
    assert!(matches!(edit(session, IMPORT, params), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    review
}

/// The rows with this change, as `(field, before, after)`.
fn rows(review: &Value, change: &str) -> Vec<(Value, Value, Value)> {
    let listed = review["rows"].as_array().unwrap();
    listed.iter().filter(|row| row["change"] == change).map(|row| (row["field"].clone(), row["before"].clone(), row["after"].clone())).collect()
}

/// The fields of the rows with this change that give a reason.
fn reasons(review: &Value, change: &str) -> Vec<String> {
    let listed = review["rows"].as_array().unwrap();
    let given = listed.iter().filter(|row| row["change"] == change && row["reason"].is_string());
    given.map(|row| row["field"].as_str().unwrap().to_owned()).collect()
}

/// A copy of `document` with another value at `pointer`.
fn with(document: &Value, pointer: &str, value: Value) -> Value {
    let mut changed = document.clone();
    *changed.pointer_mut(pointer).unwrap() = value;
    changed
}

/// Exporting, importing into an empty project and exporting again gives the same rules under the
/// new board's ID. One Undo takes everything back, and the result saves and opens again.
#[test]
fn a_rule_set_round_trips_into_an_empty_project_as_one_undo_step() {
    let mut first = source();
    let document = export(&mut first);
    let mut second = empty();
    let before = second.snapshot().unwrap();
    let revision = second.revision();
    let review = import(&mut second, &document, json!({}));
    assert_eq!(second.revision(), revision + 1);
    assert_eq!(rows(&review, "added").len(), 5, "{review}");
    // The only limit looser than the built-in default is listed on its own.
    assert_eq!(rows(&review, "changed"), [(json!("clearance_nm"), json!(200_000), json!(150_000))]);
    assert_eq!(review["rows"].as_array().unwrap().len(), 6);
    assert_eq!(review["mapping"]["board"]["project"], json!(board(&second)));

    let mut expected = with(&document, "/source_board", json!(board(&second)));
    for rule in expected["scoped_rules"].as_array_mut().unwrap() {
        if rule["scope"].get("boards").is_some() {
            rule["scope"]["boards"] = json!([board(&second)]);
        }
    }
    assert_eq!(export(&mut second), expected);
    // The null class of a parallel run limit still means any net.
    assert_eq!(saved(&second).parallel_runs, saved(&first).parallel_runs);
    assert!(saved(&second).parallel_runs[0].classes[1].is_none());

    let imported = second.snapshot().unwrap();
    let reopened = decode_documents(&encode_documents(imported).unwrap()).unwrap();
    let target = reopened.board_target().unwrap();
    assert_eq!(serde_json::to_value(reopened.board_view(target).unwrap().rule_set("Shared rules").unwrap()).unwrap(), expected);

    second.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &second.snapshot().unwrap());
}

/// The same project always gives the same bytes, and they read back to the same rule set.
#[test]
fn exported_bytes_are_deterministic() {
    let session = source();
    let project = session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let set = view.rule_set("Shared rules").unwrap();
    let bytes = set.encode().unwrap();
    assert_eq!(bytes, view.rule_set("Shared rules").unwrap().encode().unwrap());
    assert!(bytes.ends_with(b"}\n"));
    let read = RuleSet::decode(&bytes).unwrap();
    assert_eq!((read.encode().unwrap(), &read), (bytes, &set));
    // A board without saved rules says nothing about them.
    let bare = empty();
    let project = bare.project().unwrap();
    assert!(project.board_view(project.board_target().unwrap()).unwrap().rule_set("Bare").unwrap().board.is_none());
}

/// Template slots preserve cross-references, including wildcards and combined selectors. Nothing
/// identifying the source project, its classes, nets, board or rules should be needed to read it.
#[test]
fn template_preserves_relationships_without_source_objects() {
    let mut session = source();
    for (name, x) in [("PrivateClock", 0), ("PrivateData", 25_400_000)] {
        edit(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":x,"y_nm":0})).unwrap();
    }
    let project = session.project().unwrap();
    let nets: Vec<_> = project.net_registry.records.iter().filter(|record| matches!(record.state, nets::State::Active {})).map(|r| r.id).collect();
    assert_eq!(nets.len(), 2);
    let power_id = named(&session, "Power").id;
    let signal_id = named(&session, "Signal").id;
    let power = usize::from(power_id > signal_id);
    let signal = 1 - power;
    rule(&mut session, "Private rule", json!({"nets":nets,"net_classes":[power_id]}));
    rule(&mut session, "Private rule", json!({"nets":[nets[0]]}));
    rule(&mut session, "Private rule", json!({"nets":[nets[1]]}));
    let original = export(&mut session);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let reply = session.execute(EXPORT_TEMPLATE, &json!({"board":board(&session)})).unwrap();
    assert_eq!(reply["revision"], revision);
    let template = &reply["template"];
    assert_eq!(template["format"], TEMPLATE_FORMAT);
    assert_eq!(template, &session.execute(EXPORT_TEMPLATE, &json!({})).unwrap()["template"]);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(export(&mut session), original);

    let text = template.to_string();
    for name in ["\"name\"", "\"id\"", "source_board", "Power", "Signal", "Everywhere", "Private", "Template"] {
        assert!(!text.contains(name), "{text}");
    }
    let records = ["net_classes", "scoped_rules"].into_iter().flat_map(|key| original[key].as_array().unwrap());
    for id in records.map(|record| record["id"].clone()).chain([original["source_board"].clone(), json!(nets[0]), json!(nets[1])]) {
        assert!(!text.contains(id.as_str().unwrap()), "{text}");
    }
    let mut expected_board = original["board"].clone();
    expected_board["parallel_runs"][0]["classes"] = json!([power, null]);
    expected_board["parallel_runs"][1]["classes"] = json!([signal, power]);
    assert_eq!(template["board"], expected_board);
    let classes = &template["net_classes"];
    assert_eq!(classes[power]["rules"], original["net_classes"][power]["rules"]);
    assert_eq!(classes[power]["thermal"], json!({"connection":"solid"}));
    assert_eq!(classes[power]["clearance_to"], json!({(signal.to_string()):800_000}));
    assert_eq!(classes[signal], json!({"rules":{"max_via_drill_nm":500_000}}));
    let rules = template["scoped_rules"].as_array().unwrap();
    let mut scopes = vec![
        json!({}),
        json!({"boards":[0],"net_classes":[0,1]}),
        json!({"nets":[0,1],"net_classes":[power]}),
        json!({"nets":[0]}),
        json!({"nets":[1]}),
    ];
    for rule in rules {
        let scope = scopes.swap_remove(scopes.iter().position(|scope| scope == &rule["scope"]).unwrap());
        assert_eq!(*rule, json!({"kind":"clearance_nm","scope":scope,"value_nm":250_000,"priority":2,"enabled":{"live":false,"full":true}}));
    }
    assert!(scopes.is_empty());
    let decoded = RuleTemplate::decode(text.as_bytes()).unwrap();
    let bytes = decoded.encode().unwrap();
    assert!(bytes.ends_with(b"}\n"));
    assert_eq!(RuleTemplate::decode(&bytes).unwrap(), decoded);
    assert!(RuleSet::decode(&bytes).is_err());
    assert!(session.execute(PREVIEW, &json!({"document":template})).is_err());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

#[test]
fn template_omits_default_drill_and_slot_limits_and_preserves_overrides() {
    let template = source().execute(EXPORT_TEMPLATE, &json!({})).unwrap()["template"].clone();
    for &field in crate::board::rules::HOLE_DRILL_LIMIT_FIELDS {
        // Default limits are absent, so insert a key rather than replacing an existing value.
        assert!(template["board"]["values"].get(field).is_none(), "{field}");
        let mut document = template.clone();
        document["board"]["values"][field] = json!(if field.starts_with("min_") { 0 } else { 100_000_000 });
        assert!(RuleTemplate::decode(document.to_string().as_bytes()).is_err(), "{field}");
        document["board"]["values"][field] = json!(250_000);
        let decoded = RuleTemplate::decode(document.to_string().as_bytes()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), document, "{field}");
    }
}

#[test]
fn template_enum_fields_require_strings() {
    let mut template = source().execute(EXPORT_TEMPLATE, &json!({})).unwrap()["template"].clone();
    template["net_classes"][0]["thermal"] = json!({"thermal_gap_nm":200_000,"spoke_width_nm":300_000});
    let decode = |document: &Value| RuleTemplate::decode(document.to_string().as_bytes());
    assert_eq!(serde_json::to_value(decode(&template).unwrap()).unwrap(), template);
    template["net_classes"][0]["thermal"]["connection"] = json!("solid");
    let layers = "/board/parallel_runs/0/layers";
    let connection = "/net_classes/0/thermal/connection";
    for (path, name) in [(layers, "same"), (layers, "neighboring"), (connection, "solid"), (connection, "thermal"), (connection, "none")] {
        let valid = with(&template, path, json!(name));
        assert_eq!(serde_json::to_value(decode(&valid).unwrap()).unwrap(), valid);
        let object = with(&template, path, json!({(name):null}));
        let error = decode(&object).unwrap_err();
        assert!(error.contains("string"), "{path}: {error}");
    }
    for path in [layers, connection] {
        for value in [json!(null), json!("unknown"), json!(0), json!(false), json!([])] {
            assert!(decode(&with(&template, path, value)).is_err(), "{path}");
        }
    }
}

#[test]
fn template_rejects_project_fields_bad_slots_and_invalid_limits() {
    let mut session = source();
    let template = session.execute(EXPORT_TEMPLATE, &json!({})).unwrap()["template"].clone();
    for (path, value) in [
        ("/format", json!("pcbcraft-rule-template/2")),
        ("/board/values/clearance_nm", json!(-1)),
        ("/board/parallel_runs/0/classes", json!([2, null])),
        ("/net_classes/0", json!({"rules":{},"name":"Power"})),
        ("/net_classes/0", json!({"rules":{},"thermal":["solid"]})),
        ("/net_classes/0", json!({"rules":{},"thermal":{"unknown":1}})),
        ("/net_classes/0", json!({"rules":{},"thermal":{"thermal_gap_nm":null}})),
        ("/net_classes/0", json!({"rules":{},"thermal":{"spoke_width_nm":null}})),
        ("/board/hole_spacing", json!({})),
        ("/board/solder_mask", json!({})),
        ("/net_classes/0", json!({"rules":{},"clearance_to":{"0":1}})),
        ("/net_classes/0", json!({"rules":{},"clearance_to":{"2":1}})),
        ("/net_classes/0", json!({"rules":{},"clearance_to":{"01":100_000}})),
        ("/net_classes/0", json!({"rules":{},"clearance_to":{"+1":100_000}})),
        ("/net_classes/0", json!({"rules":{"clearance_nm":-1}})),
        ("/scoped_rules/0/value_nm", json!(-1)),
        ("/scoped_rules/0/scope", json!({"boards":null})),
        ("/scoped_rules/0/scope", json!({"net_classes":[]})),
        ("/scoped_rules/0/scope", json!({"net_classes":[2]})),
        ("/scoped_rules/0/scope", json!({"net_classes":[0,0]})),
        ("/scoped_rules/0/scope", json!({"net_classes":[1,0]})),
        ("/scoped_rules/0/scope", json!({"nets":[1]})),
        ("/scoped_rules/0/scope", json!({"nets":[Uuid::from_u128(1)]})),
    ] {
        let invalid = with(&template, path, value);
        assert!(RuleTemplate::decode(invalid.to_string().as_bytes()).is_err(), "{invalid}");
    }
    let duplicate_slot = with(&template, "/net_classes/0", json!({"rules":{},"clearance_to":{"1":100_000,"01":200_000}}));
    assert!(RuleTemplate::decode(duplicate_slot.to_string().as_bytes()).is_err());
    let mut named = template.clone();
    named["scoped_rules"][0]["name"] = json!("Local");
    assert!(RuleTemplate::decode(named.to_string().as_bytes()).is_err());
    let repeated = template.to_string().replacen('{', "{\"net_classes\":[],", 1);
    assert!(RuleTemplate::decode(repeated.as_bytes()).is_err());
    assert!(RuleTemplate::decode(&vec![b' '; MAX_BYTES + 1]).unwrap_err().contains("1 MiB"));
    let bare = empty().execute(EXPORT_TEMPLATE, &json!({})).unwrap();
    assert_eq!(bare["template"], json!({"format":TEMPLATE_FORMAT,"net_classes":[],"scoped_rules":[]}));
}

/// A project whose full rule set exceeds 1 MiB (due to pretty JSON overhead) can still export a
/// template and round-trip CSV when each stays within 1 MiB, while ordinary JSON export and
/// oversized CSV export are still refused.
#[test]
fn template_exports_when_rule_set_exceeds_limit_but_template_fits() {
    let mut session = empty();
    for index in 0..256 {
        let name = format!("Net{index}");
        edit(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":index * 2_540_000,"y_nm":0})).unwrap();
    }
    let base_snapshot = session.snapshot().unwrap();
    let nets: Vec<Uuid> = session
        .project()
        .unwrap()
        .net_registry
        .records
        .iter()
        .filter(|record| matches!(record.state, nets::State::Active {}))
        .map(|r| r.id)
        .collect();
    assert_eq!(nets.len(), 256);
    for index in 0..81 {
        rule(&mut session, &format!("Rule {index}"), json!({"nets":nets}));
    }
    let export_err = session.execute(EXPORT, &json!({"name":"Oversized"})).unwrap_err();
    assert!(matches!(export_err, CommandError::InvalidParams(ref msg) if msg.contains("1 MiB")), "{export_err}");
    let reply = session.execute(EXPORT_TEMPLATE, &json!({})).unwrap();
    let template_bytes = serde_json::to_vec(&reply["template"]).unwrap();
    let decoded = RuleTemplate::decode(&template_bytes).unwrap();
    assert!(decoded.encode().unwrap().len() <= MAX_BYTES);
    assert_eq!(reply["template"]["scoped_rules"].as_array().unwrap().len(), 81);

    // The same 81-rule board stays well below 1 MiB in CSV, so export, decode, preview and
    // re-import must all succeed while ordinary JSON export stays refused.
    let csv_reply = session.execute(EXPORT_CSV, &json!({"name":"Oversized"})).unwrap();
    let csv = csv_reply["csv"].as_str().unwrap().to_owned();
    assert!(csv.len() <= MAX_BYTES);
    let csv_doc = RuleCsvDocument::decode(csv.as_bytes()).unwrap();
    assert_eq!(csv_doc.encode().unwrap(), csv);
    assert_eq!(csv_doc.rule_set.scoped_rules.as_ref().unwrap().len(), 81);

    let mut dst = Session::default();
    dst.open_snapshot(base_snapshot);
    let review = dst.execute(PREVIEW_CSV, &json!({"csv":csv})).unwrap();
    assert_eq!((&review["unresolved"], &review["errors"]), (&json!([]), &json!([])));
    assert!(review["acceptance"].is_string(), "{review}");
    edit(&mut dst, IMPORT_CSV, json!({"csv":csv,"acceptance":review["acceptance"]})).unwrap();
    assert_eq!(dst.project().unwrap().design_rules().len(), 81);

    // Adding enough rules to push the canonical CSV past 1 MiB is still refused on CSV export.
    for index in 81..111 {
        rule(&mut session, &format!("Rule {index}"), json!({"nets":nets}));
    }
    let csv_err = session.execute(EXPORT_CSV, &json!({"name":"Oversized"})).unwrap_err();
    assert!(matches!(csv_err, CommandError::InvalidParams(ref msg) if msg.contains("1 MiB")), "{csv_err}");
}

/// Importing the same file again matches every record and adds no undo step.
#[test]
fn a_repeated_import_changes_nothing() {
    let document = export(&mut source());
    let mut session = empty();
    import(&mut session, &document, json!({}));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    for options in [json!({}), json!({"remove_missing":true,"apply_looser_limits":true})] {
        let review = import(&mut session, &document, options);
        assert_eq!(review["rows"], json!([]));
        assert!(review["mapping"]["net_classes"].as_array().unwrap().iter().all(|entry| entry["by"] == "id"));
    }
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Build the source from native records, not the importer: a matching mistake in both directions
/// must not hide a changed ID, selector or dimension. Only the native records have revisions.
#[test]
fn the_published_fixture_matches_the_original_board() {
    let bytes = include_bytes!("fixtures/five-rules.json");
    let document: Value = serde_json::from_slice(bytes).unwrap();
    let mut snapshot = empty().snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let pcb = Arc::make_mut(&mut project.board);
    let crate::board::identity::Ownership::Explicit(Some(registration)) = &mut pcb.ownership else {
        panic!("expected a registered board");
    };
    registration.id = serde_json::from_value(document["source_board"].clone()).unwrap();
    let mut settings = document["board"].clone();
    settings["format"] = json!("pcbcraft-rules/1");
    settings["id"] = json!(Uuid::from_u128(42));
    pcb.rules = Some(serde_json::from_value(settings).unwrap());

    let native = |record: &Value| {
        let mut record = record.clone();
        record["revision"] = json!(1);
        record
    };
    let catalog = Arc::make_mut(&mut project.net_classes);
    for class in document["net_classes"].as_array().unwrap() {
        catalog.definitions.push(serde_json::from_value(native(class)).unwrap());
    }
    catalog.format = catalog.content_format().into();
    let rules = Arc::make_mut(&mut project.design_rules);
    for rule in document["scoped_rules"].as_array().unwrap() {
        rules.push(Arc::new(serde_json::from_value(native(rule)).unwrap()));
    }

    // Save and reopen to check references and dimensions under the project's own validation.
    let reopened = decode_documents(&encode_documents(snapshot).unwrap()).unwrap();
    assert_eq!(reopened.net_classes().definitions.len(), 2);
    assert_eq!(reopened.design_rules().len(), 5);
    let mut session = Session::default();
    session.open_snapshot(reopened);
    let params = json!({"name":document["name"],"board":board(&session)});
    for _ in 0..2 {
        let result = session.execute(EXPORT, &params).unwrap();
        assert_eq!(result["rule_set"], document);
        assert_eq!(RuleSet::from_value(&result["rule_set"]).unwrap().encode().unwrap(), bytes.as_slice());
    }
}

/// The shared fixture, which the published schema is checked against too, is in canonical form. In
/// another project its source board stands for that project's board, and only those IDs change.
#[test]
fn the_published_fixture_round_trips() {
    let bytes = include_bytes!("fixtures/five-rules.json");
    let set = RuleSet::decode(bytes).unwrap();
    assert_eq!(String::from_utf8(set.encode().unwrap()).unwrap(), String::from_utf8(bytes.to_vec()).unwrap());

    let document: Value = serde_json::from_slice(bytes).unwrap();
    let mut session = empty();
    import(&mut session, &document, json!({}));
    let exported = session.execute(EXPORT, &json!({"name":set.name})).unwrap()["rule_set"].to_string();
    let here = board(&session).to_string();
    assert!(!exported.contains(&set.source_board.to_string()));
    assert_eq!(serde_json::from_str::<Value>(&exported.replace(&here, &set.source_board.to_string())).unwrap(), document);
}

/// A class with another ID matches by its name, and every reference to it follows.
#[test]
fn a_unique_name_matches_and_carries_its_references() {
    let document = export(&mut source());
    let mut session = empty();
    let own = class(&mut session, "Power", json!({}));
    let review = import(&mut session, &document, json!({}));
    let by: Vec<_> = review["mapping"]["net_classes"].as_array().unwrap().iter().map(|entry| entry["by"].as_str().unwrap()).collect();
    assert!(by.contains(&"name") && by.contains(&"added"), "{by:?}");
    let power = named(&session, "Power");
    assert_eq!((power.id, power.revision), (own, 2));
    assert_eq!(power.clearance_to.keys().copied().collect::<Vec<_>>(), [named(&session, "Signal").id]);
    let runs = saved(&session).parallel_runs;
    assert_eq!(runs[0].classes, [Some(own), None]);
    assert_eq!(runs[1].classes[1], Some(own));
    let scoped = session.project().unwrap().design_rules().iter().find(|rule| rule.name == "Power here").unwrap();
    assert!(scoped.scope.names_class(own));
    assert!(scoped.scope.net_classes.as_ref().unwrap().is_sorted());
    // The second import finds the same records.
    assert_eq!(import(&mut session, &document, json!({}))["rows"], json!([]));
}

/// Two classes of one name on either side are not guessed between.
#[test]
fn ambiguous_names_stop_the_import() {
    let document = export(&mut source());
    let mut session = empty();
    class(&mut session, "Signal", json!({}));
    class(&mut session, "Signal", json!({}));
    let review = refused(&mut session, &document, json!({"remove_missing":true}));
    assert!(review["unresolved"].as_array().unwrap().iter().any(|entry| entry["name"] == "Signal" && entry["field"] == "name"), "{review}");
    assert!(rows(&review, "removed").is_empty(), "{review}");

    // The same with both in the file and one in the project.
    let mut twice = source();
    let signal = named(&twice, "Signal").id;
    let power = named(&twice, "Power").id;
    let update = json!({"class":power,"name":"Signal","rules":{}});
    edit(&mut twice, net_classes::UPDATE, update).unwrap();
    let document = export(&mut twice);
    let mut session = empty();
    class(&mut session, "Signal", json!({}));
    let review = refused(&mut session, &document, json!({}));
    let names = |id: Uuid| review["unresolved"].as_array().unwrap().iter().any(|entry| entry["field"] == "name" && entry["reference"] == json!(id));
    assert!(names(signal) && names(power), "{review}");
    // Without a class of that name in the project both are added.
    import(&mut empty(), &document, json!({}));
}

/// Only the file's own board is known; any other board or class ID is reported.
#[test]
fn unknown_ids_are_unresolved() {
    let document = export(&mut source());
    let mut session = empty();
    let own = board(&session);
    let index = document["scoped_rules"].as_array().unwrap().iter().position(|rule| rule["name"] == "Power here").unwrap();
    // Not even the ID of the board imported into, which the file cannot mean.
    for foreign in [Uuid::from_u128(77), own] {
        let changed = with(&document, &format!("/scoped_rules/{index}/scope/boards"), json!([foreign]));
        let review = refused(&mut session, &changed, json!({}));
        assert_eq!(review["unresolved"][0]["reference"], json!(foreign));
        assert_eq!(review["unresolved"][0]["field"], "scope.boards");
    }
    let changed = with(&document, "/board/parallel_runs/0/classes/0", json!(Uuid::from_u128(78)));
    let review = refused(&mut session, &changed, json!({}));
    assert_eq!(review["unresolved"][0]["field"], "parallel_runs");
}

/// Either section can require a newer reader independently of the other one.
#[test]
fn portable_hole_formats_follow_the_exported_keys() {
    for (board_limit, class_limit) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut session = empty();
        if board_limit {
            set_board(&mut session, Values { min_non_plated_drill_nm: 500_000, ..Values::default() }, json!({}));
        }
        let rules = if class_limit { json!({"min_plated_slot_width_nm":400_000}) } else { json!({"clearance_nm":300_000}) };
        let id = class(&mut session, "Power", rules);
        rule(&mut session, "Power clearance", json!({"net_classes":[id]}));
        let document = export(&mut session);
        let extended = board_limit || class_limit;
        assert_eq!(document["format"], if extended { HOLE_FORMAT } else { FORMAT });
        // Neither vocabulary can express a net restriction. Ignoring it would broaden the rule.
        let mut restricted = document.clone();
        restricted["scoped_rules"][0]["scope"]["nets"] = json!([Uuid::from_u128(7)]);
        assert!(RuleSet::from_value(&restricted).is_err());
        let wrong = with(&document, "/format", json!(if extended { FORMAT } else { HOLE_FORMAT }));
        let mut target = empty();
        assert!(target.execute(PREVIEW, &json!({"document":wrong})).is_err());
        assert!(edit(&mut target, IMPORT, json!({"document":wrong,"acceptance":"0".repeat(64)})).is_err());
        import(&mut target, &document, json!({}));
        assert_eq!(export(&mut target), with(&document, "/source_board", json!(board(&target))));
        if board_limit {
            set_board(&mut session, Values::default(), json!({}));
        }
        if class_limit {
            edit(&mut session, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{"min_plated_drill_nm":0}})).unwrap();
            assert_eq!(export(&mut session)["format"], HOLE_FORMAT);
            edit(&mut session, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{}})).unwrap();
        }
        assert_eq!(export(&mut session)["format"], FORMAT);
    }
    let legacy = export(&mut source());
    for field in crate::board::rules::HOLE_DRILL_LIMIT_FIELDS {
        let mut bad = legacy.clone();
        bad["board"]["values"][*field] = json!(if field.starts_with("min_") { 0 } else { 100_000_000 });
        assert!(RuleSet::from_value(&bad).is_err(), "{field}");
    }
}

/// Importing legacy defaults must not silently remove plated or non-plated hole limits.
#[test]
fn rule_sets_keep_hole_limits_until_explicitly_loosened() {
    let mut session = empty();
    let strict = Values {
        min_plated_drill_nm: 300_000,
        max_plated_drill_nm: 5_000_000,
        min_plated_slot_width_nm: 400_000,
        max_plated_slot_width_nm: 6_000_000,
        min_non_plated_drill_nm: 500_000,
        max_non_plated_drill_nm: 7_000_000,
        min_non_plated_slot_width_nm: 600_000,
        max_non_plated_slot_width_nm: 8_000_000,
        ..Values::default()
    };
    set_board(&mut session, strict, json!({}));
    let mut document = export(&mut session);
    let mut target = empty();
    import(&mut target, &document, json!({}));
    assert_eq!(saved(&target).values, strict);
    assert_eq!(saved(&target).format, "pcbcraft-rules/2");
    document["board"]["values"] = json!(Values::default());
    document["format"] = json!(FORMAT);
    let review = import(&mut target, &document, json!({}));
    assert_eq!(rows(&review, "kept").len(), 8);
    assert_eq!(saved(&target).values, strict);
    import(&mut target, &document, json!({"apply_looser_limits":true}));
    assert_eq!(saved(&target).values, Values::default());
    assert_eq!(saved(&target).format, "pcbcraft-rules/1");
}

/// Board limits only get tighter, in either direction, unless the import asks for looser ones.
/// Preferred sizes are not limits.
#[test]
fn looser_board_limits_are_kept_unless_applied() {
    let mut session = empty();
    let strict = Values { clearance_nm: 300_000, max_via_drill_nm: 1_000_000, min_track_width_nm: 100_000, ..Values::default() };
    let run = json!({"classes":[null,null],"layers":"same","gap_nm":300_000,"length_nm":10_000_000});
    let extra = json!({"hole_spacing":{"hole_to_hole_nm":250_000,"hole_to_copper_nm":200_000},"solder_mask":{"min_mask_sliver_nm":100_000},"parallel_runs":[run]});
    set_board(&mut session, strict, extra);
    let original = saved(&session);
    let mut document = export(&mut session);
    document["board"]["values"]["clearance_nm"] = json!(200_000);
    document["board"]["values"]["max_via_drill_nm"] = json!(2_000_000);
    document["board"]["values"]["min_track_width_nm"] = json!(120_000);
    document["board"]["values"]["preferred_track_width_nm"] = json!(200_000);
    document["board"]["hole_spacing"] = json!({"hole_to_hole_nm":300_000});
    document["board"].as_object_mut().unwrap().remove("solder_mask");
    document["board"]["parallel_runs"][0]["length_nm"] = json!(15_000_000);

    let review = import(&mut session, &document, json!({}));
    let kept: Vec<_> = rows(&review, "kept")
        .into_iter()
        .map(|(field, before, after)| {
            assert_eq!(before, after);
            field
        })
        .collect();
    assert_eq!(kept, ["clearance_nm", "max_via_drill_nm", "hole_to_copper_nm", "min_mask_sliver_nm", "parallel_runs"]);
    let after = saved(&session);
    assert_eq!(after.id, original.id);
    assert_eq!(after.values, Values { min_track_width_nm: 120_000, preferred_track_width_nm: 200_000, ..strict });
    assert_eq!(after.hole_spacing, Some(HoleSpacing { hole_to_hole_nm: Some(300_000), hole_to_copper_nm: Some(200_000) }));
    assert_eq!((after.solder_mask, &after.parallel_runs), (original.solder_mask, &original.parallel_runs));
    // Nothing more happens the second time.
    let revision = session.revision();
    import(&mut session, &document, json!({}));
    assert_eq!(session.revision(), revision);

    let review = import(&mut session, &document, json!({"apply_looser_limits":true}));
    assert!(rows(&review, "kept").is_empty());
    assert_eq!(reasons(&review, "changed"), ["clearance_nm", "max_via_drill_nm", "hole_to_copper_nm", "min_mask_sliver_nm", "parallel_runs"]);
    let after = saved(&session);
    assert_eq!((after.values.clearance_nm, after.values.max_via_drill_nm), (200_000, 2_000_000));
    assert_eq!((after.solder_mask, after.parallel_runs[0].length_nm), (None, 15_000_000));
    assert_eq!(after.hole_spacing, Some(HoleSpacing { hole_to_hole_nm: Some(300_000), hole_to_copper_nm: None }));
}

/// A saved parallel run limit only goes when a limit in the file covers it: one for more nets,
/// from as far away and at most as long.
#[test]
fn parallel_run_limits_are_never_silently_loosened() {
    let mut session = empty();
    let power = class(&mut session, "Power", json!({}));
    let run = |classes: Value, gap: i64, length: i64| json!({"classes":classes,"layers":"same","gap_nm":gap,"length_nm":length});
    set_board(&mut session, Values::default(), json!({"parallel_runs":[run(json!([power, null]), 300_000, 10_000_000)]}));
    let document = export(&mut session);
    for (proposed, kept) in [
        (json!([]), true),
        (json!([run(json!([null, power]), 300_000, 10_000_000)]), false),
        (json!([run(json!([null, null]), 300_000, 10_000_000)]), false),
        (json!([run(json!([null, null]), 200_000, 10_000_000)]), true),
        (json!([run(json!([power, power]), 300_000, 1_000_000)]), true),
        (json!([run(json!([power, null]), 400_000, 20_000_000)]), true),
    ] {
        let changed = with(&document, "/board/parallel_runs", proposed.clone());
        let review = preview(&mut session, &changed, &json!({}));
        assert_eq!(!rows(&review, "kept").is_empty(), kept, "{proposed}");
        assert_eq!(rows(&review, "removed").len(), usize::from(proposed[0]["classes"] == json!([null, null]) && !kept), "{proposed}");
        assert!(review["errors"].as_array().unwrap().is_empty(), "{review}");
    }
}

/// A class keeps its own stricter limits and its electrical intent, and takes everything else.
#[test]
fn an_updated_class_keeps_stricter_limits_and_its_electrical_intent() {
    let mut session = source();
    let power = named(&session, "Power").id;
    let signal = named(&session, "Signal").id;
    let target = json!({"kind":"net_class","project":session.project().unwrap().id(),"class":power});
    let voltage = json!({"working_voltage":{"magnitude":{"value":"48","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}});
    edit(&mut session, nets::intent::SET, json!({"version":1,"target":target,"intent":voltage})).unwrap();
    let intent = named(&session, "Power").authored_intent.clone();
    assert!(!intent.is_empty());
    let document = export(&mut session);
    let index = document["net_classes"].as_array().unwrap().iter().position(|class| class["id"] == json!(power)).unwrap();
    let mut changed = document.clone();
    changed["net_classes"][index] = json!({"id":power,"name":"Supply","rules":{"clearance_nm":200_000,"min_track_width_nm":400_000}});
    let review = import(&mut session, &changed, json!({}));
    assert_eq!(rows(&review, "kept").len(), 2, "{review}");
    let supply = named(&session, "Supply");
    assert_eq!(supply.rules, Rules::from([(Property::ClearanceNm, 300_000), (Property::MinTrackWidthNm, 400_000)]));
    assert_eq!(supply.clearance_to, Clearances::from([(signal, 800_000)]));
    assert!(supply.thermal.is_empty());
    assert_eq!(supply.authored_intent, intent);

    import(&mut session, &changed, json!({"apply_looser_limits":true}));
    let supply = named(&session, "Supply");
    assert_eq!(supply.rules[&Property::ClearanceNm], 200_000);
    assert!(supply.clearance_to.is_empty());
    assert_eq!(supply.authored_intent, intent);
}

/// A kept limit that contradicts the file's preferred size is an error, not another adjustment.
#[test]
fn a_kept_limit_that_contradicts_the_file_is_reported() {
    let mut session = empty();
    set_board(&mut session, Values { min_track_width_nm: 200_000, preferred_track_width_nm: 250_000, ..Values::default() }, json!({}));
    let mut document = export(&mut session);
    document["board"]["values"]["min_track_width_nm"] = json!(100_000);
    document["board"]["values"]["preferred_track_width_nm"] = json!(150_000);
    let review = refused(&mut session, &document, json!({}));
    assert_eq!(review["errors"].as_array().unwrap().len(), 1, "{review}");
    import(&mut session, &document, json!({"apply_looser_limits":true}));
    assert_eq!(saved(&session).values.preferred_track_width_nm, 150_000);
}

/// Removing what the file lacks is opt-in, touches only sections the file has, and never takes a
/// class that nets or remaining rules use.
#[test]
fn missing_classes_are_removed_only_when_asked_and_unused() {
    let mut session = routed_fixture();
    let used = class(&mut session, "Used", json!({}));
    class(&mut session, "Unused", json!({}));
    rule(&mut session, "Old rule", json!({}));
    let document = export(&mut empty());
    assert_eq!(preview(&mut session, &document, &json!({}))["rows"], json!([]));
    let mut silent = document.clone();
    silent.as_object_mut().unwrap().remove("net_classes");
    silent.as_object_mut().unwrap().remove("scoped_rules");
    assert_eq!(preview(&mut session, &silent, &json!({"remove_missing":true}))["rows"], json!([]));

    let project = session.project().unwrap();
    let anchor = nets::Anchor {
        kind: nets::AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: *project.components.keys().next().unwrap(),
        terminal: "1".into(),
    };
    edit(&mut session, nets::SET_CLASSES, json!({"target":nets::ClassTarget::Derived { anchor },"classes":[used]})).unwrap();
    let review = refused(&mut session, &document, json!({"remove_missing":true}));
    let errors = review["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{review}");
    assert!(errors[0].as_str().unwrap().contains("\"Used\"") && errors[0].as_str().unwrap().contains("1 net"), "{review}");

    session.apply("edit.undo", &Value::Null).unwrap();
    let review = import(&mut session, &document, json!({"remove_missing":true,"apply_looser_limits":true}));
    assert_eq!(rows(&review, "removed").len(), 3);
    assert!(session.project().unwrap().net_classes().definitions.is_empty());
    assert!(session.project().unwrap().design_rules().is_empty());
}

/// A class stays while a rule that remains names it, and goes together with one that does not.
#[test]
fn a_removed_class_is_checked_against_the_rules_that_remain() {
    let mut session = empty();
    let power = class(&mut session, "Power", json!({}));
    rule(&mut session, "Power rule", json!({"net_classes":[power]}));
    let document = export(&mut empty());
    let mut classes_only = document.clone();
    classes_only.as_object_mut().unwrap().remove("scoped_rules");
    let review = refused(&mut session, &classes_only, json!({"remove_missing":true}));
    assert!(review["errors"][0].as_str().unwrap().contains("design rule \"Power rule\""), "{review}");
    // The rule is a limit, so it stays too, and the class with it, until looser limits are applied.
    refused(&mut session, &document, json!({"remove_missing":true}));
    import(&mut session, &document, json!({"remove_missing":true,"apply_looser_limits":true}));
    assert!(session.project().unwrap().net_classes().definitions.is_empty());
}

/// Broken files are refused by the decoder and leave the project alone.
#[test]
fn unreadable_documents_change_nothing() {
    let mut session = empty();
    let document = export(&mut source());
    let before = session.snapshot().unwrap();
    let mut scoped = document.clone();
    scoped["scoped_rules"][0]["scope"] = json!({"nets":[Uuid::from_u128(1)]});
    let mut intent = document.clone();
    intent["net_classes"][0]["authored_intent"] = json!({});
    let mut twice = document.clone();
    twice["net_classes"][1]["id"] = twice["net_classes"][0]["id"].clone();
    for (bad, named) in [
        (with(&document, "/format", json!("pcbcraft-rule-set/3")), "pcbcraft-rule-set/3"),
        (with(&document, "/source_board", json!(Uuid::nil())), "board"),
        (with(&document, "/board/values/clearance_nm", json!(-1)), "Copper clearance"),
        (with(&document, "/board/values", json!([1, 2])), "map of distinct native identities"),
        (with(&document, "/net_classes", Value::Null), "null"),
        (with(&document, "/scoped_rules/0/value_nm", json!(-1)), "clearance_nm"),
        (scoped, "nets"),
        (intent, "authored_intent"),
        (twice, "unique"),
        (json!({}), "format"),
    ] {
        let error = session.execute(PREVIEW, &json!({"document":bad})).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains(named)), "{named}: {error}");
        let params = json!({"document":bad,"acceptance":"0".repeat(64)});
        assert!(edit(&mut session, IMPORT, params).is_err());
    }
    let text = serde_json::to_string(&document).unwrap();
    let repeated = text.replacen("\"name\":", "\"name\":\"Twice\",\"name\":", 1);
    assert!(RuleSet::decode(repeated.as_bytes()).unwrap_err().contains("Duplicate"));
    assert!(RuleSet::decode(&vec![b' '; MAX_BYTES + 1]).unwrap_err().contains("1 MiB"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An acceptance code fits one project state, document and choice of options only.
#[test]
fn stale_acceptance_and_revision_change_nothing() {
    let document = export(&mut source());
    let mut session = empty();
    let review = preview(&mut session, &document, &json!({}));
    let accepted = json!({"document":document,"acceptance":review["acceptance"]});
    let before = session.snapshot().unwrap();

    let mut stale = accepted.clone();
    stale["expected_revision"] = json!(session.revision() - 1);
    assert!(matches!(session.apply(IMPORT, &stale), Err(CommandError::StaleRevision { .. })));
    let mut other_options = accepted.clone();
    other_options["remove_missing"] = json!(true);
    assert!(matches!(edit(&mut session, IMPORT, other_options), Err(CommandError::InvalidParams(_))));
    let mut other_document = accepted.clone();
    other_document["document"]["name"] = json!("Other rules");
    assert!(matches!(edit(&mut session, IMPORT, other_document), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    // An edit in between makes the code stale even at the new revision.
    class(&mut session, "Late", json!({}));
    let late = session.snapshot().unwrap();
    assert!(matches!(edit(&mut session, IMPORT, accepted), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&late, &session.snapshot().unwrap()));
}

/// A project without a board has no rule set to export or to receive.
#[test]
fn rule_sets_need_a_board() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for command in [EXPORT, EXPORT_TEMPLATE] {
        assert!(!session.available(command));
        assert!(matches!(session.execute(command, &json!({})), Err(CommandError::Unavailable(_))));
    }
}

/// The edit's own checks count in the preview. Stored teardrops refuse new board limits, so the
/// preview gives that reason and no acceptance, and the import changes nothing.
#[test]
fn what_the_edit_refuses_is_refused_in_the_preview() {
    use crate::board::teardrop::{UNSUPPORTED, tests::regeneration::checked_site};
    let (mut session, _) = checked_site();
    let mut other = empty();
    set_board(&mut other, Values { clearance_nm: 250_000, ..Values::default() }, json!({}));
    let document = export(&mut other);
    let review = refused(&mut session, &document, json!({}));
    assert_eq!(review["errors"], json!([UNSUPPORTED]));
    assert_eq!(review["unresolved"], json!([]));
}

/// Every way a file can weaken a project's scoped rule keeps that part of the rule, and the rest of
/// the file's version still applies. With looser limits the file's version is taken whole.
#[test]
fn a_scoped_rule_is_not_loosened_unless_asked() {
    let mut session = empty();
    let classes = ["Power", "Signal", "Clock"].map(|name| class(&mut session, name, json!({})));
    let [power, signal, clock] = classes;
    rule(&mut session, "Spacing", json!({"net_classes":[power, signal]}));
    let document = export(&mut session);
    let here = board(&session);
    let sorted = |mut ids: Vec<Uuid>| {
        ids.sort();
        json!(ids)
    };
    let both = json!({"net_classes":sorted(vec![power, signal])});
    for (field, value, kept) in [
        ("value_nm", json!(200_000), Some(json!(250_000))),
        ("value_nm", json!(300_000), None),
        ("scope", json!({"net_classes":[power]}), Some(both.clone())),
        ("scope", json!({"net_classes":sorted(vec![power, clock])}), Some(both.clone())),
        ("scope", json!({"boards":[here],"net_classes":both["net_classes"]}), Some(both.clone())),
        ("scope", json!({"net_classes":sorted(classes.to_vec())}), None),
        ("scope", json!({}), None),
        ("enabled", json!({"live":false,"full":false}), Some(json!({"live":false,"full":true}))),
        ("enabled", json!({"live":true,"full":true}), None),
        ("kind", json!("min_track_width_nm"), Some(json!("clearance_nm"))),
    ] {
        let before = document["scoped_rules"][0][field].clone();
        let changed = with(&with(&document, &format!("/scoped_rules/0/{field}"), value.clone()), "/scoped_rules/0/priority", json!(7));
        let review = preview(&mut session, &changed, &json!({}));
        let priority = (json!("priority"), json!(2), json!(7));
        let mut whole = vec![(json!(field), before, value.clone()), priority.clone()];
        if field == "enabled" {
            // Rows are in the order of the rule's fields.
            whole.reverse();
        }
        match &kept {
            Some(kept) => {
                assert_eq!(rows(&review, "kept"), [(json!(field), kept.clone(), kept.clone())], "{field} {value}");
                assert!(review["rows"].as_array().unwrap().iter().any(|row| row["change"] == "kept" && row["reason"].is_string()));
                // A rule about something else has no priority to give to this one.
                let others = if field == "kind" { vec![] } else { vec![priority.clone()] };
                assert_eq!(rows(&review, "changed"), others, "{field} {value}");
            }
            None => {
                assert_eq!(rows(&review, "kept"), [], "{field} {value}");
                assert_eq!(rows(&review, "changed"), whole, "{field} {value}");
            }
        }
        let review = preview(&mut session, &changed, &json!({"apply_looser_limits":true}));
        assert_eq!(rows(&review, "kept"), []);
        assert_eq!(rows(&review, "changed"), whole, "{field} {value}");
        // What gets looser says so; the new priority and a stricter value do not.
        assert_eq!(reasons(&review, "changed"), if kept.is_some() { vec![field.to_owned()] } else { vec![] }, "{field} {value}");
    }

    // Switching one check off and another on keeps the first and takes the second.
    let swapped = with(&document, "/scoped_rules/0/enabled", json!({"live":true,"full":false}));
    let review = import(&mut session, &swapped, json!({}));
    let on = (json!("enabled"), json!({"live":false,"full":true}), json!({"live":true,"full":true}));
    assert_eq!((rows(&review, "changed"), rows(&review, "kept")), (vec![on.clone()], vec![on]));
    let saved = &session.project().unwrap().design_rules()[0];
    assert_eq!((saved.enabled, saved.value_nm, saved.revision), (design_rules::Enabled { live: true, full: true }, 250_000, 2));
}

/// A maximum is loosened by raising it. Preferred sizes and switched-off rules limit nothing, so
/// they take the file's version and can be removed.
#[test]
fn only_scoped_rules_that_limit_something_are_kept() {
    for (kind, on, value_nm, kept) in [
        ("max_via_drill_nm", true, 600_000, true),
        ("max_via_drill_nm", true, 400_000, false),
        ("preferred_track_width_nm", true, 400_000, false),
        ("clearance_nm", false, 400_000, false),
    ] {
        let mut session = empty();
        let definition = json!({"name":"Rule","kind":kind,"scope":{},"value_nm":500_000,"priority":1,"enabled":{"live":on,"full":on}});
        edit(&mut session, design_rules::CREATE, json!({"definition":definition})).unwrap();
        let document = export(&mut session);
        let review = preview(&mut session, &with(&document, "/scoped_rules/0/value_nm", json!(value_nm)), &json!({}));
        assert_eq!(rows(&review, "kept").len(), usize::from(kept), "{kind} {value_nm}");
        assert_eq!(rows(&review, "changed").len(), usize::from(!kept), "{kind} {value_nm}");

        let limits = on && kind != "preferred_track_width_nm";
        let missing = with(&document, "/scoped_rules", json!([]));
        // Only the removal of a rule that limits something gives a reason.
        let review = preview(&mut session, &missing, &json!({"remove_missing":true,"apply_looser_limits":true}));
        let removed: Vec<_> = review["rows"].as_array().unwrap().iter().filter(|row| row["change"] == "removed").collect();
        assert_eq!(removed.len(), 1, "{kind} {on}");
        assert_eq!(removed[0]["reason"].is_string(), limits, "{kind} {on}");
        let review = import(&mut session, &missing, json!({"remove_missing":true}));
        assert_eq!(rows(&review, if limits { "kept" } else { "removed" }).len(), 1, "{kind} {on}");
        assert_eq!(session.project().unwrap().design_rules().len(), usize::from(limits));
        import(&mut session, &missing, json!({"remove_missing":true,"apply_looser_limits":true}));
        assert!(session.project().unwrap().design_rules().is_empty());
    }
}
/// A net class named by a schematic directive cannot be removed by `rule_set.import`, and
/// `rule_set.preview` reports the directive alongside any other class-in-use error.
#[test]
fn a_removed_class_referenced_by_a_schematic_directive_is_refused() {
    let mut session = empty();
    let dir_class = class(&mut session, "DirectiveClass", json!({}));
    let other_class = class(&mut session, "OtherClass", json!({}));
    rule(&mut session, "Other rule", json!({"net_classes":[other_class]}));
    edit(&mut session, crate::net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":0,"y_nm":0})).unwrap();
    let project = session.project().unwrap();
    let project_id = project.id();
    let net = project.net_registry.records.iter().find(|record| record.primary.object == project.net_labels()[0].id).unwrap().id;
    let directive = crate::directives::Directive {
        id: Uuid::from_u128(77),
        net,
        entries: vec![crate::directives::Entry::Class { class: dir_class }],
        topology_changed: false,
    };
    let rev = session.revision();
    session.set_schematic_directives(project_id, rev, vec![directive.clone()]).unwrap();

    let mut classes_only = export(&mut empty());
    classes_only.as_object_mut().unwrap().remove("scoped_rules");
    // Both removed classes are reported together so another error never hides the directive user.
    let review = refused(&mut session, &classes_only, json!({"remove_missing":true}));
    let errors: Vec<&str> = review["errors"].as_array().unwrap().iter().map(|e| e.as_str().unwrap()).collect();
    assert_eq!(errors.len(), 2, "{review}");
    assert!(errors.iter().any(|e| e.contains("\"DirectiveClass\"") && e.contains(&format!("schematic directive {}", directive.id))), "{review}");
    assert!(errors.iter().any(|e| e.contains("\"OtherClass\"") && e.contains("design rule \"Other rule\"")), "{review}");

    // When only the directive-referenced class would be removed, preview and import still refuse
    // with the directive message rather than a raw encoder error.
    let mut keep_other = export(&mut session);
    keep_other.as_object_mut().unwrap().remove("scoped_rules");
    keep_other["net_classes"].as_array_mut().unwrap().retain(|c| c["name"] != "DirectiveClass");
    let review = refused(&mut session, &keep_other, json!({"remove_missing":true}));
    let errors: Vec<&str> = review["errors"].as_array().unwrap().iter().map(|e| e.as_str().unwrap()).collect();
    assert_eq!(errors.len(), 1, "{review}");
    assert!(errors[0].contains("\"DirectiveClass\"") && errors[0].contains(&format!("schematic directive {}", directive.id)), "{review}");

    // Removing the schematic directive allows the unused class to be removed on import.
    let rev = session.revision();
    session.set_schematic_directives(project_id, rev, vec![]).unwrap();
    import(&mut session, &keep_other, json!({"remove_missing":true}));
    assert_eq!(session.project().unwrap().net_classes().definitions.len(), 1);
    assert_eq!(session.project().unwrap().net_classes().definitions[0].name, "OtherClass");
}

/// Unsupported scope selectors and non-portable rule kinds fail decoding by name and never
/// broaden a rule or appear as ordinary unresolved IDs. Mismatched version labels are refused in
/// every combination, while a valid `/3` net-aware file reports an unknown net under `unresolved`.
#[test]
fn unsupported_selectors_and_mismatched_versions_are_distinguished_from_unresolved_ids() {
    let mut session = empty();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let base = export(&mut source());
    let hole_source = {
        let mut s = source();
        set_board(&mut s, Values { min_non_plated_drill_nm: 500_000, ..Values::default() }, json!({}));
        export(&mut s)
    };
    assert_eq!(hole_source["format"], HOLE_FORMAT);

    // Unsupported selectors are rejected at decode time across /1, /2 and /3.
    let unknown_net = Uuid::from_u128(999);
    let mut net_doc = base.clone();
    net_doc["format"] = json!(NET_FORMAT);
    net_doc["scoped_rules"][0]["scope"] = json!({"nets":[unknown_net]});
    for template in [&base, &hole_source, &net_doc] {
        for (selector, value) in [
            ("layers", json!(["F.Cu"])),
            ("layer_group", json!("outer")),
            ("area", json!("keepout-1")),
            ("class_pair", json!([Uuid::from_u128(1), Uuid::from_u128(2)])),
        ] {
            let mut bad = template.clone();
            bad["scoped_rules"][0]["scope"][selector] = value;
            let error = session.execute(PREVIEW, &json!({"document":bad})).unwrap_err();
            assert!(matches!(&error, CommandError::InvalidParams(msg) if msg.contains(selector)), "{selector}: {error}");
            assert!(edit(&mut session, IMPORT, json!({"document":bad,"acceptance":"0".repeat(64)})).is_err());
        }
    }

    // Per-net electrical length bounds are not portable scoped rule kinds.
    for non_portable_kind in ["max_length_nm", "max_delay_ps", "working_voltage"] {
        let bad = with(&net_doc, "/scoped_rules/0/kind", json!(non_portable_kind));
        assert!(RuleSet::from_value(&bad).is_err(), "{non_portable_kind}");
        assert!(matches!(session.execute(PREVIEW, &json!({"document":bad})), Err(CommandError::InvalidParams(_))));
    }

    // Mismatched version labels are refused across all three formats plus unknown labels.
    for (bad, expected) in [
        (with(&net_doc, "/format", json!(FORMAT)), NET_FORMAT),
        (with(&net_doc, "/format", json!(HOLE_FORMAT)), NET_FORMAT),
        (with(&base, "/format", json!(NET_FORMAT)), FORMAT),
        (with(&hole_source, "/format", json!(NET_FORMAT)), HOLE_FORMAT),
        (with(&base, "/format", json!("pcbcraft-rule-set/99")), FORMAT),
    ] {
        let error = session.execute(PREVIEW, &json!({"document":bad})).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(msg) if msg.contains(expected)), "{expected}: {error}");
    }

    // By contrast, a valid `/3` file with an unknown net decodes cleanly and flags the specific
    // net UUID under `unresolved` with no acceptance and no project change.
    let review = refused(&mut session, &net_doc, json!({}));
    assert_eq!(review["unresolved"].as_array().unwrap().len(), 1, "{review}");
    assert_eq!(review["unresolved"][0]["field"], "scope.nets");
    assert_eq!(review["unresolved"][0]["reference"], json!(unknown_net));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Importing a rule set (even with `apply_looser_limits` and `remove_missing`) leaves board
/// stackup setup, fabrication profile capability findings, and per-net electrical intent intact,
/// and never exports those design- or fab-owned records into the portable rule set.
#[test]
fn rule_set_import_leaves_fabrication_constraints_and_net_intent_unchanged() {
    use crate::{
        ADD_TRACKS, ADD_VIA,
        board::{
            drc::{capability::CHECK_CAPABILITY, tests::outline},
            fabrication_profile::CURRENT_FORMAT,
            track::tests::copper_layers,
        },
        net_labels,
        nets::{NetAddress, intent},
    };

    let mut session = routed_fixture();
    outline(&mut session);
    let front = copper_layers(&session)[0];
    let points = json!([{"x_nm":0,"y_nm":30_000_000},{"x_nm":8_000_000,"y_nm":30_000_000}]);
    edit(&mut session, ADD_TRACKS, json!({"layer":front,"width_nm":100_000,"points":points})).unwrap();
    edit(&mut session, ADD_VIA, json!({"at":{"x_nm":15_000_000,"y_nm":30_000_000},"via_diameter_nm":500_000,"via_drill_nm":200_000})).unwrap();

    // Attach per-net electrical intent to a promoted net.
    edit(&mut session, net_labels::ADD, json!({"name":"HV_NET","style":"local","x_nm":0,"y_nm":50_800_000})).unwrap();
    let records = &session.project().unwrap().net_registry.records;
    let hv_net = records.iter().find(|record| matches!(record.state, nets::State::Active {})).unwrap().id;
    let project = session.project().unwrap();
    let net_target = json!({"kind":"net","address":NetAddress { project: project.id(), scope: project.net_scope(), net: hv_net }});
    let voltage = json!({"working_voltage":{"magnitude":{"value":"60","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}});
    edit(&mut session, intent::SET, json!({"version":1,"target":net_target,"intent":voltage})).unwrap();

    let strict_profile = json!({
        "format":CURRENT_FORMAT,"id":Uuid::from_u128(70),"revision":1,"name":"Fab Standard",
        "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},
        "units":{"length":"nm","ratio":"1"},
        "constraints":{"copper":{"min_trace_width_nm":127_000},"holes":{"min_finished_plated_hole_nm":250_000}}
    });
    let capability_before = session.execute(CHECK_CAPABILITY, &json!({"profile":strict_profile})).unwrap()["capability_check"].clone();
    assert_eq!((&capability_before["passed"], &capability_before["total"]), (&json!(false), &json!(2)));
    let setup_before = session.project().unwrap().board_setup().cloned().expect("routed fixture has board setup");
    let intent_before = session.execute(intent::INSPECT, &json!({"version":1,"target":net_target})).unwrap();

    // Exporting never includes stackup setup, fabrication profile, or per-net electrical intent.
    let exported_text = export(&mut session).to_string();
    assert!(!exported_text.contains("HV_NET") && !exported_text.contains("authored_intent") && !exported_text.contains("working_voltage"));

    // Import a looser rule set with both switches enabled.
    let mut loose_source = empty();
    let loose_values = Values { min_track_width_nm: 80_000, preferred_track_width_nm: 100_000, min_via_drill_nm: 150_000, ..Values::default() };
    set_board(&mut loose_source, loose_values, json!({}));
    let document = export(&mut loose_source);
    let before_import = session.snapshot().unwrap();
    import(&mut session, &document, json!({"apply_looser_limits":true,"remove_missing":true}));
    assert_eq!(saved(&session).values.min_track_width_nm, 80_000);
    assert_eq!(saved(&session).values.min_via_drill_nm, 150_000);

    // Stackup setup, fabrication profile findings, and per-net electrical intent are all unchanged.
    assert_eq!(session.project().unwrap().board_setup(), Some(&setup_before));
    let capability_after = session.execute(CHECK_CAPABILITY, &json!({"profile":strict_profile})).unwrap()["capability_check"].clone();
    assert_eq!(capability_after, capability_before);
    let intent_after = session.execute(intent::INSPECT, &json!({"version":1,"target":net_target})).unwrap();
    assert_eq!(intent_after["intent"], intent_before["intent"]);

    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before_import, &session.snapshot().unwrap());
}

/// Comparing a rule set with itself, or with a copy imported into another board and re-exported
/// (including classes matched by unique name across different IDs and reordered parallel runs),
/// produces an empty diff. Works without an open project and in read-only sessions.
#[test]
fn diff_of_identical_and_reexported_documents_is_empty() {
    let mut first = source();
    let doc_a = export(&mut first);

    let mut bare = Session::default();
    assert!(bare.available(DIFF));
    let same = bare.execute(DIFF, &json!({"before":doc_a,"after":doc_a})).unwrap();
    assert_eq!(same["entries"], json!([]));
    assert_eq!(same["summary"], json!({"added":0,"changed":0,"removed":0}));
    assert_eq!(bare.apply(DIFF, &json!({"before":doc_a,"after":doc_a})).unwrap(), 0);

    let mut readonly = Session::with_scope(crate::SessionScope::ReadOnly);
    let ro = readonly.execute(DIFF, &json!({"before":doc_a,"after":doc_a})).unwrap();
    assert_eq!(ro["entries"], json!([]));

    // Export from source, import into a target that already has a "Power" class with a different
    // UUID (matched by unique name), and re-export: diff must still be empty.
    let mut second = empty();
    let _existing_power = class(&mut second, "Power", json!({"clearance_nm":100_000}));
    import(&mut second, &doc_a, json!({"apply_looser_limits":true}));
    let mut doc_b = export(&mut second);
    // Swap the class pair order on the parallel run; equivalent limits must not produce a diff.
    if let Some(runs) = doc_b["board"]["parallel_runs"].as_array_mut() {
        for run in runs {
            if let Some(pair) = run["classes"].as_array_mut() {
                pair.reverse();
            }
        }
    }

    let compared = bare.execute(DIFF, &json!({"before":doc_a,"after":doc_b})).unwrap();
    assert_eq!(compared["entries"], json!([]), "{compared}");
    assert_eq!(compared["summary"], json!({"added":0,"changed":0,"removed":0}));
    assert_eq!(compared["mapping"]["board"]["by"], json!("board"));
    assert!(
        compared["mapping"]["net_classes"].as_array().unwrap().iter().any(|entry| entry["name"] == "Power" && entry["by"] == "name"),
        "{}",
        compared["mapping"]
    );
}

/// Every modified board section, net class, and scoped design rule appears exactly once in
/// `entries`, even when multiple fields change on the same record, alongside added and removed
/// records across /1, /2 and /3 formats.
#[test]
fn diff_lists_each_changed_rule_once_across_all_sections() {
    let mut first = source();
    let doc_a = export(&mut first);
    let mut doc_b = doc_a.clone();

    // Change multiple board fields at once: clearance, hole_spacing, solder_mask, and parallel_runs.
    doc_b["board"]["values"]["clearance_nm"] = json!(180_000);
    doc_b["board"]["values"]["min_track_width_nm"] = json!(140_000);
    doc_b["board"]["hole_spacing"]["hole_to_hole_nm"] = json!(300_000);
    doc_b["board"]["hole_spacing"]["hole_to_copper_nm"] = json!(220_000);
    doc_b["board"].as_object_mut().unwrap().remove("solder_mask");
    doc_b["board"]["parallel_runs"][0]["gap_nm"] = json!(350_000);
    doc_b["board"]["parallel_runs"].as_array_mut().unwrap().pop();
    doc_b["board"]["parallel_runs"].as_array_mut().unwrap().push(json!({
        "classes": [null, null],
        "layers": "same",
        "gap_nm": 400_000,
        "length_nm": 10_000_000
    }));

    // Modify multiple fields on the first net class, remove the second, and add a third.
    let classes_b = doc_b["net_classes"].as_array_mut().unwrap();
    let power_id = classes_b[0]["id"].as_str().unwrap().to_owned();
    let signal_id = classes_b[1]["id"].as_str().unwrap().to_owned();
    classes_b[0]["name"] = json!("Main Power");
    classes_b[0]["rules"]["clearance_nm"] = json!(350_000);
    classes_b[0]["rules"]["min_track_width_nm"] = json!(400_000);
    classes_b[0]["thermal"] = json!({"connection":"thermal","thermal_gap_nm":200_000,"spoke_width_nm":300_000});
    classes_b.remove(1);
    let added_class_id = Uuid::from_u128(0x9001).to_string();
    classes_b.push(json!({
        "id": added_class_id,
        "name": "Analog",
        "rules": {"clearance_nm": 250_000}
    }));

    // Modify multiple fields on the first scoped rule, remove the second, and add a /3 net-scoped rule.
    let rules_b = doc_b["scoped_rules"].as_array_mut().unwrap();
    let first_rule_id = rules_b[0]["id"].as_str().unwrap().to_owned();
    let removed_rule_id = rules_b[1]["id"].as_str().unwrap().to_owned();
    rules_b[0]["name"] = json!("Everywhere strict");
    rules_b[0]["value_nm"] = json!(320_000);
    rules_b[0]["priority"] = json!(5);
    rules_b[0]["enabled"] = json!({"live":true,"full":true});
    rules_b.remove(1);
    let added_rule_id = Uuid::from_u128(0x9002).to_string();
    rules_b.push(json!({
        "id": added_rule_id,
        "name": "Clock net",
        "kind": "clearance_nm",
        "scope": {"nets": [Uuid::from_u128(0x9003).to_string()]},
        "value_nm": 300_000,
        "priority": 4,
        "enabled": {"live": true, "full": true}
    }));
    doc_b["format"] = json!(NET_FORMAT);

    let mut session = Session::default();
    let reply = session.execute(DIFF, &json!({"before":doc_a,"after":doc_b})).unwrap();
    let entries = reply["entries"].as_array().unwrap();
    // 1 board (changed) + 3 net_classes (changed, removed, added) + 3 scoped_rules (changed, removed, added) = 7 entries.
    assert_eq!(entries.len(), 7, "{reply}");
    assert_eq!(reply["summary"], json!({"added":2,"changed":3,"removed":2}));

    // Every (section, id) pair appears at most once.
    let keys: BTreeSet<(&str, &str)> = entries.iter().map(|e| (e["section"].as_str().unwrap(), e["id"].as_str().unwrap())).collect();
    assert_eq!(keys.len(), entries.len(), "duplicate entries in diff: {reply}");

    let board_entry = &entries[0];
    assert_eq!((board_entry["section"].as_str(), board_entry["change"].as_str()), (Some("board"), Some("changed")));
    let board_fields: Vec<&str> = board_entry["fields"].as_array().unwrap().iter().map(|f| f["field"].as_str().unwrap()).collect();
    assert!(board_fields.contains(&"clearance_nm") && board_fields.contains(&"min_track_width_nm"));
    assert!(board_fields.contains(&"hole_to_hole_nm") && board_fields.contains(&"hole_to_copper_nm"));
    assert!(board_fields.contains(&"min_mask_sliver_nm"));
    assert_eq!(board_fields.iter().filter(|&&f| f == "parallel_runs").count(), 3);

    let class_entry = entries.iter().find(|e| e["section"] == "net_classes" && e["id"] == power_id).unwrap();
    assert_eq!(class_entry["change"], json!("changed"));
    let class_fields: BTreeSet<&str> = class_entry["fields"].as_array().unwrap().iter().map(|f| f["field"].as_str().unwrap()).collect();
    assert!(
        class_fields.contains("name")
            && class_fields.contains("clearance_nm")
            && class_fields.contains("min_track_width_nm")
            && class_fields.contains("thermal")
    );

    assert_eq!(entries.iter().find(|e| e["section"] == "net_classes" && e["id"] == signal_id).unwrap()["change"], json!("removed"));
    assert_eq!(entries.iter().find(|e| e["section"] == "net_classes" && e["id"] == added_class_id).unwrap()["change"], json!("added"));

    let rule_entry = entries.iter().find(|e| e["section"] == "scoped_rules" && e["id"] == first_rule_id).unwrap();
    assert_eq!(rule_entry["change"], json!("changed"));
    let rule_fields: BTreeSet<&str> = rule_entry["fields"].as_array().unwrap().iter().map(|f| f["field"].as_str().unwrap()).collect();
    assert_eq!(rule_fields, BTreeSet::from(["name", "value_nm", "priority", "enabled"]));
    assert_eq!(entries.iter().find(|e| e["section"] == "scoped_rules" && e["id"] == removed_rule_id).unwrap()["change"], json!("removed"));
    assert_eq!(entries.iter().find(|e| e["section"] == "scoped_rules" && e["id"] == added_rule_id).unwrap()["change"], json!("added"));

    // Board section added / removed cases.
    let mut without_board = doc_a.clone();
    without_board.as_object_mut().unwrap().remove("board");
    let added_board = session.execute(DIFF, &json!({"before":without_board,"after":doc_a})).unwrap();
    assert_eq!(added_board["entries"].as_array().unwrap().len(), 1);
    assert_eq!(added_board["entries"][0]["change"], json!("added"));
    let removed_board = session.execute(DIFF, &json!({"before":doc_a,"after":without_board})).unwrap();
    assert_eq!(removed_board["entries"].as_array().unwrap().len(), 1);
    assert_eq!(removed_board["entries"][0]["change"], json!("removed"));
}

/// Invalid or mismatched-version documents are refused cleanly by `rules.diff`.
#[test]
fn diff_refuses_invalid_documents() {
    let mut first = source();
    let valid = export(&mut first);
    let mut bad = valid.clone();
    bad["format"] = json!("pcbcraft-rule-set/99");

    let mut session = Session::default();
    for invalid in [Value::Null, json!(false), json!(1), json!("text"), json!([]), bad] {
        for side in ["before", "after"] {
            let mut params = json!({"before":valid,"after":valid});
            params[side] = invalid.clone();
            let prefix = format!("{side}:");
            for err in [session.execute(DIFF, &params).unwrap_err(), session.apply(DIFF, &params).unwrap_err()] {
                assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.starts_with(&prefix)), "{err}");
            }
        }
    }

    let mut wrong_version = valid.clone();
    wrong_version["board"]["values"]["min_plated_drill_nm"] = json!(300_000);
    let err_ver = session.execute(DIFF, &json!({"before":valid,"after":wrong_version})).unwrap_err();
    assert!(matches!(err_ver, CommandError::InvalidParams(ref msg) if msg.starts_with("after:")), "{err_ver}");
}

/// Missing and unknown parameters remain catalog errors, not document errors.
#[test]
fn diff_preserves_parameter_checks() {
    let valid = export(&mut source());
    let mut session = Session::default();
    for (params, expected) in [
        (json!({"after":valid}), "`rules.diff` needs `before`"),
        (json!({"before":valid}), "`rules.diff` needs `after`"),
        (json!({"before":valid,"after":valid,"extra":true}), "`rules.diff` has no parameter `extra`"),
    ] {
        for err in [session.execute(DIFF, &params).unwrap_err(), session.apply(DIFF, &params).unwrap_err()] {
            assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg == expected), "{err}");
        }
    }
}

/// A class paired by name has another ID in each document. A reference in one document to the ID
/// the class has only in the other names no class there, so it is a difference in either direction,
/// alone or next to a reference to the class itself.
#[test]
fn diff_keeps_unlisted_class_references_apart_from_classes_paired_by_name() {
    let [power, high_before, high_after] = [0xa001, 0xb002, 0xa002].map(|id| Uuid::from_u128(id).to_string());
    let rule_id = Uuid::from_u128(0xc001).to_string();
    // A document whose "High voltage" class has the ID `high`. The clearances of "Power", one
    // parallel run limit for each of `runs`, and one rule scope refer to classes.
    let document = |high: &str, clearances: Value, runs: &[&str], scope: &[&str]| {
        let runs: Vec<Value> =
            runs.iter().map(|class| json!({"classes":[class,null],"layers":"same","gap_nm":300_000,"length_nm":20_000_000})).collect();
        json!({
            "format":FORMAT, "name":"Shared rules", "source_board":Uuid::from_u128(0xd001),
            "board":{"values":Values::default(),"parallel_runs":runs},
            "net_classes":[
                {"id":power,"name":"Power","rules":{},"clearance_to":clearances},
                {"id":high,"name":"High voltage","rules":{}}
            ],
            "scoped_rules":[{"id":rule_id,"name":"Spacing","kind":"clearance_nm","scope":{"net_classes":scope},
                "value_nm":250_000,"priority":2,"enabled":{"live":true,"full":true}}]
        })
    };
    // The changed fields, as `(section, field, before, after)`, after checking that the opposite
    // comparison finds the same number of them.
    let compare = |before: &Value, after: &Value| {
        let mut session = Session::default();
        let mut fields = |before: &Value, after: &Value| {
            let reply = session.execute(DIFF, &json!({"before":before,"after":after})).unwrap();
            let paired = reply["mapping"]["net_classes"].as_array().unwrap().iter().any(|entry| entry["by"] == "name");
            assert!(paired, "{reply}");
            let mut listed = Vec::new();
            for entry in reply["entries"].as_array().unwrap() {
                assert_eq!(entry["change"], "changed", "{reply}");
                for field in entry["fields"].as_array().unwrap() {
                    let section = entry["section"].as_str().unwrap().to_owned();
                    listed.push((section, field["field"].as_str().unwrap().to_owned(), field["before"].clone(), field["after"].clone()));
                }
            }
            listed
        };
        let found = fields(before, after);
        assert_eq!(found.len(), fields(after, before).len(), "{found:?}");
        found
    };
    let (old, new) = (high_before.as_str(), high_after.as_str());
    let before = document(old, json!({old:400_000}), &[old], &[old]);
    let field = format!("clearance_to.{old}");
    let clearance = |from: Value, to: Value| ("net_classes".to_owned(), field.clone(), from, to);

    // References that follow the class to its other ID are no difference.
    let followed = compare(&before, &document(new, json!({new:400_000}), &[new], &[new]));
    assert!(followed.is_empty(), "{followed:?}");

    // Only the other document's ID: the reference to the class is gone, and an unlisted one is new.
    let stale = document(new, json!({old:400_000}), &[new], &[new]);
    assert_eq!(compare(&before, &stale), [clearance(json!(400_000), Value::Null), clearance(Value::Null, json!(400_000))]);
    let found = compare(&before, &document(new, json!({new:400_000}), &[old], &[new]));
    let run = &before["board"]["parallel_runs"][0];
    let row = |from: &Value, to: &Value| ("board".to_owned(), "parallel_runs".to_owned(), from.clone(), to.clone());
    assert_eq!(found, [row(run, &Value::Null), row(&Value::Null, run)]);
    let scope = |ids: &[&str]| ("scoped_rules".to_owned(), "scope".to_owned(), json!({"net_classes":[old]}), json!({"net_classes":ids}));
    assert_eq!(compare(&before, &document(new, json!({new:400_000}), &[new], &[old])), [scope(&[old])]);

    // Both IDs: each reference is compared on its own, so a lower clearance is not hidden.
    let both = document(new, json!({new:300_000,old:500_000}), &[new], &[new]);
    assert_eq!(compare(&before, &both), [clearance(json!(400_000), json!(300_000)), clearance(Value::Null, json!(500_000))]);
    let both = document(new, json!({new:400_000,old:200_000}), &[new], &[new]);
    assert_eq!(compare(&before, &both), [clearance(Value::Null, json!(200_000))]);
    let found = compare(&before, &document(new, json!({new:400_000}), &[new, old], &[new]));
    assert_eq!(found, [row(&Value::Null, run)]);
    assert_eq!(compare(&before, &document(new, json!({new:400_000}), &[new], &[new, old])), [scope(&[new, old])]);
}

/// Add a named local net label and return its label object ID and persistent net UUID.
fn add_net(session: &mut Session, name: &str, x_nm: i64) -> (String, Uuid) {
    edit(session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0})).unwrap();
    let label_id = session.project().unwrap().net_labels().last().unwrap().object_id();
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == name).unwrap();
    (label_id, Uuid::parse_str(net["id"].as_str().unwrap()).unwrap())
}

/// Assign a persistent net to an exact set of class UUIDs.
fn bind_net(session: &mut Session, net: Uuid, classes: &[Uuid]) {
    let project = session.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id(),"scope":project.net_scope(),"net":net});
    edit(session, nets::SET_CLASSES, json!({"target":target,"classes":classes})).unwrap();
}

/// Active class UUIDs bound to `net`.
fn net_class_ids(session: &Session, net: Uuid) -> BTreeSet<Uuid> {
    session.project().unwrap().net_registry.record(net).unwrap().class_bindings.iter().map(|binding| binding.class).collect()
}

/// Exporting a full board rule set and active class memberships to CSV and importing into another
/// board reproduces all rules, classes, scoped rules and memberships in one Undo step, preserves
/// RFC 4180 / CWE-1236 formula-guarded names losslessly, and turns a repeat import into a no-op.
#[test]
fn csv_round_trip_exports_and_imports_rules_and_class_memberships() {
    let mut src = source();
    // Add an empty class with formula-like punctuation and a drill limit on board + class.
    let guarded_name = "=Power, \"HV\"";
    let hv = class(&mut src, guarded_name, json!({"min_plated_drill_nm":200_000}));
    let empty_class = class(&mut src, "Empty", json!({}));
    let mut values = saved(&src).values;
    values.min_plated_drill_nm = 250_000;
    let extra = json!({
        "hole_spacing":{"hole_to_hole_nm":250_000,"hole_to_copper_nm":300_000},
        "solder_mask":{"min_mask_sliver_nm":100_000},
        "parallel_runs":saved(&src).parallel_runs
    });
    set_board(&mut src, values, extra);

    let (_, src_net_a) = add_net(&mut src, "VIN", 0);
    let (_, src_net_b) = add_net(&mut src, "CLK", 25_400_000);
    let src_power = named(&src, "Power").id;
    let src_signal = named(&src, "Signal").id;
    bind_net(&mut src, src_net_a, &[src_power, hv]);
    bind_net(&mut src, src_net_b, &[src_signal, empty_class]);
    let src_board = board(&src);
    rule(&mut src, "Clock net", json!({"boards":[src_board],"nets":[src_net_b]}));

    let reply = src.execute(EXPORT_CSV, &json!({"name":"=Shared, \"CSV\""})).unwrap();
    let csv = reply["csv"].as_str().unwrap().to_owned();
    assert!(csv.ends_with("\r\n"));
    // Formula-like names are guarded on export with a leading apostrophe.
    assert!(csv.contains("\"'=Power, \"\"HV\"\"\""), "{csv}");
    assert!(csv.contains("\"'=Shared, \"\"CSV\"\"\""), "{csv}");

    // Canonical decode + re-encode is byte-for-byte identical, and also accepts UTF-8 BOM + LF.
    let decoded = RuleCsvDocument::decode(csv.as_bytes()).unwrap();
    assert_eq!(decoded.encode().unwrap(), csv);
    let bom_lf = format!("\u{feff}{}", csv.replace("\r\n", "\n"));
    assert_eq!(RuleCsvDocument::decode(bom_lf.as_bytes()).unwrap(), decoded);

    // Prepare a target project with its own active nets and one pre-existing class matched by name.
    let mut dst = empty();
    let (_, dst_net_a) = add_net(&mut dst, "VIN", 0);
    let (_, dst_net_b) = add_net(&mut dst, "CLK", 25_400_000);
    let dst_power = class(&mut dst, "Power", json!({"clearance_nm":200_000}));
    let before_snapshot = dst.snapshot().unwrap();
    let before_rev = dst.revision();

    // Retarget persistent net IDs in the CSV to the destination project's active nets.
    let csv_for_dst = csv.replace(&src_net_a.to_string(), &dst_net_a.to_string()).replace(&src_net_b.to_string(), &dst_net_b.to_string());

    // Dry-run preview mutates nothing and returns a valid acceptance digest.
    let review = dst.execute(PREVIEW_CSV, &json!({"csv":csv_for_dst})).unwrap();
    assert_eq!(dst.revision(), before_rev);
    assert!(Arc::ptr_eq(&dst.snapshot().unwrap(), &before_snapshot));
    assert_eq!((&review["unresolved"], &review["errors"]), (&json!([]), &json!([])));
    assert!(review["acceptance"].is_string(), "{review}");
    assert!(review["rows"].as_array().unwrap().iter().any(|row| row["section"] == "class_memberships" && row["change"] == "added"));

    // Import applies everything in one Undo step.
    edit(&mut dst, IMPORT_CSV, json!({"csv":csv_for_dst,"acceptance":review["acceptance"]})).unwrap();
    assert_eq!(dst.revision(), before_rev + 1);
    assert_eq!(saved(&dst).values, saved(&src).values);
    assert_eq!(saved(&dst).hole_spacing, saved(&src).hole_spacing);
    assert_eq!(saved(&dst).solder_mask, saved(&src).solder_mask);
    assert_eq!(named(&dst, guarded_name).rules.get(&Property::MinPlatedDrillNm), Some(&200_000));
    assert_eq!(named(&dst, "Empty").rules.len(), 0);
    // "Power" was matched by name, so destination net A joins destination Power + added HV class.
    assert_eq!(net_class_ids(&dst, dst_net_a), BTreeSet::from([dst_power, hv]));
    assert_eq!(net_class_ids(&dst, dst_net_b), BTreeSet::from([src_signal, empty_class]));

    // Re-importing the exact same CSV is a no-op with 0 rows and no new Undo step.
    let rev_after = dst.revision();
    let again = dst.execute(PREVIEW_CSV, &json!({"csv":csv_for_dst})).unwrap();
    assert_eq!(again["rows"], json!([]));
    edit(&mut dst, IMPORT_CSV, json!({"csv":csv_for_dst,"acceptance":again["acceptance"]})).unwrap();
    assert_eq!(dst.revision(), rev_after);

    // One Undo step restores the exact pre-import snapshot (rules, classes, and memberships).
    dst.execute("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&dst.snapshot().unwrap(), &before_snapshot));
}

/// CSV import protects tighter existing limits and limiting class memberships unless
/// `apply_looser_limits` is set, lets `remove_missing` + `apply_looser_limits` drop both a
/// class and its memberships in one step, preserves inherited origins, and leaves memberships
/// untouched when the `class_memberships` section is omitted.
#[test]
fn csv_import_protects_looser_limits_and_limiting_class_memberships() {
    let mut session = empty();
    let limit_class = class(&mut session, "Tight", json!({"clearance_nm":400_000}));
    let pref_class = class(&mut session, "Style", json!({"preferred_track_width_nm":500_000}));
    let (_, net_id) = add_net(&mut session, "SIG", 0);
    let (_, origin_net) = add_net(&mut session, "ORIGIN", 25_400_000);
    bind_net(&mut session, net_id, &[limit_class, pref_class]);
    // Simulate an inherited split/merge origin on `limit_class`.
    let mut inherited = (*session.snapshot().unwrap()).clone();
    Arc::make_mut(&mut Arc::make_mut(&mut inherited.net_registry).records)
        .iter_mut()
        .find(|record| record.id == net_id)
        .unwrap()
        .class_bindings
        .push(crate::nets::ClassBinding { class: limit_class, origin: origin_net });
    Arc::make_mut(&mut Arc::make_mut(&mut inherited.net_registry).records)
        .iter_mut()
        .find(|record| record.id == net_id)
        .unwrap()
        .class_bindings
        .sort();
    session.open_snapshot(Arc::new(inherited));

    // Export full CSV, then drop all memberships and both classes from the CSV.
    let exported = session.execute(EXPORT_CSV, &json!({})).unwrap()["csv"].as_str().unwrap().to_owned();
    let mut doc = RuleCsvDocument::decode(exported.as_bytes()).unwrap();

    // First verify adding an unrelated class preserves the inherited origin on `limit_class`.
    let extra_class = Uuid::from_u128(0xdead_beef_0001);
    doc.rule_set.net_classes.as_mut().unwrap().push(ClassRules {
        id: extra_class,
        name: "Extra".into(),
        rules: Rules::new(),
        clearance_to: Clearances::new(),
        thermal: Thermal::default(),
    });
    doc.class_memberships.as_mut().unwrap().push(ClassMembership { net: net_id, class: extra_class });
    let add_csv = doc.encode().unwrap();
    let review = session.execute(PREVIEW_CSV, &json!({"csv":add_csv})).unwrap();
    edit(&mut session, IMPORT_CSV, json!({"csv":add_csv,"acceptance":review["acceptance"]})).unwrap();
    let bindings = &session.project().unwrap().net_registry.record(net_id).unwrap().class_bindings;
    assert!(bindings.contains(&crate::nets::ClassBinding { class: limit_class, origin: origin_net }));
    assert!(bindings.contains(&crate::nets::ClassBinding { class: extra_class, origin: net_id }));

    // Now test omitting `class_memberships` section: removing `limit_class` must still be refused.
    let mut no_memberships = RuleCsvDocument::decode(exported.as_bytes()).unwrap();
    no_memberships.rule_set.net_classes = Some(Vec::new());
    no_memberships.class_memberships = None;
    let omitted_csv = no_memberships.encode().unwrap();
    let review = session.execute(PREVIEW_CSV, &json!({"csv":omitted_csv,"remove_missing":true,"apply_looser_limits":true})).unwrap();
    assert!(review["acceptance"].is_null(), "{review}");
    assert!(review["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("Tight")));

    // Now include empty `class_memberships` with `remove_missing: true` and `apply_looser_limits: false`:
    // `limit_class` membership is kept, `pref_class` and `extra_class` memberships are removed,
    // and removing `limit_class` is refused because `net_id` still keeps its binding to `limit_class`.
    let mut clear_all = RuleCsvDocument::decode(exported.as_bytes()).unwrap();
    clear_all.rule_set.net_classes = Some(Vec::new());
    clear_all.class_memberships = Some(Vec::new());
    let clear_csv = clear_all.encode().unwrap();
    let review = session.execute(PREVIEW_CSV, &json!({"csv":clear_csv,"remove_missing":true,"apply_looser_limits":false})).unwrap();
    assert!(review["acceptance"].is_null(), "{review}");
    let rows = review["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["section"] == "class_memberships" && r["field"] == limit_class.to_string() && r["change"] == "kept"));
    assert!(rows.iter().any(|r| r["section"] == "class_memberships" && r["field"] == pref_class.to_string() && r["change"] == "removed"));
    assert!(review["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("Tight")));

    // With both `remove_missing: true` and `apply_looser_limits: true`, both memberships and classes
    // are removed cleanly in one Undo step.
    let review = session.execute(PREVIEW_CSV, &json!({"csv":clear_csv,"remove_missing":true,"apply_looser_limits":true})).unwrap();
    assert!(review["acceptance"].is_string(), "{review}");
    edit(&mut session, IMPORT_CSV, json!({"csv":clear_csv,"remove_missing":true,"apply_looser_limits":true,"acceptance":review["acceptance"]}))
        .unwrap();
    assert!(session.project().unwrap().net_classes().definitions.is_empty());
    assert!(net_class_ids(&session, net_id).is_empty());
}

/// Malformed CSV documents, unresolved net/class references, stale/cross-command acceptance codes,
/// and read-only session import attempts are refused without mutating the project.
#[test]
fn csv_import_refuses_bad_files_unresolved_references_and_read_only_writes() {
    let mut session = empty();
    let (_, active_net) = add_net(&mut session, "ACTIVE", 0);
    let (retired_label, retired_net) = add_net(&mut session, "RETIRED", 25_400_000);
    edit(&mut session, "schematic.delete_net_label", json!({"id":retired_label})).unwrap();
    let power = class(&mut session, "Power", json!({"clearance_nm":300_000}));
    bind_net(&mut session, active_net, &[power]);
    let before = session.snapshot().unwrap();
    let before_rev = session.revision();

    // Read-only session can export and preview CSV, but cannot import.
    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(before.clone());
    let exported = ro.execute(EXPORT_CSV, &json!({})).unwrap()["csv"].as_str().unwrap().to_owned();
    let ro_preview = ro.execute(PREVIEW_CSV, &json!({"csv":exported})).unwrap();
    assert!(ro_preview["acceptance"].is_string());
    assert!(matches!(
        ro.apply(IMPORT_CSV, &json!({"csv":exported,"acceptance":ro_preview["acceptance"],"expected_revision":ro.revision()})),
        Err(CommandError::OutOfScope { command: IMPORT_CSV })
    ));

    // JSON acceptance digest cannot be replayed against `rules.import_csv`.
    let json_doc = session.execute(EXPORT, &json!({})).unwrap()["rule_set"].clone();
    let json_preview = session.execute(PREVIEW, &json!({"document":json_doc})).unwrap();
    let err = edit(&mut session, IMPORT_CSV, json!({"csv":exported,"acceptance":json_preview["acceptance"]})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err:?}");

    // Unresolved missing net, retired net, and unknown class are flagged in preview and refused.
    let missing_net = Uuid::from_u128(0x9999);
    let missing_class = Uuid::from_u128(0x8888);
    for (bad_net, bad_class, expected_field, expected_ref) in
        [(missing_net, power, "net", missing_net), (retired_net, power, "net", retired_net), (active_net, missing_class, "class", missing_class)]
    {
        let mut doc = RuleCsvDocument::decode(exported.as_bytes()).unwrap();
        doc.class_memberships = Some(vec![ClassMembership { net: bad_net, class: bad_class }]);
        let csv = doc.encode().unwrap();
        let review = session.execute(PREVIEW_CSV, &json!({"csv":csv})).unwrap();
        assert!(review["acceptance"].is_null(), "{review}");
        let expected_ref = expected_ref.to_string();
        let entry = review["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["section"] == "class_memberships" && entry["field"] == expected_field && entry["reference"] == expected_ref)
            .unwrap_or_else(|| panic!("missing expected unresolved entry in {review}"));
        if expected_field == "class" {
            let msg = entry["message"].as_str().unwrap();
            assert!(msg.contains("Class membership"), "{msg}");
            assert!(msg.contains(&active_net.to_string()) && msg.contains(&missing_class.to_string()), "{msg}");
            assert!(!msg.to_lowercase().contains("board"), "{msg}");
        }
    }

    // Membership-only CSV referencing an active net and a missing class reports a membership
    // diagnostic naming both net and class rather than blaming board rules.
    let membership_only = RuleCsvDocument {
        rule_set: RuleSet {
            format: FORMAT.into(),
            name: "Memberships only".into(),
            source_board: board(&session),
            board: None,
            net_classes: None,
            scoped_rules: None,
        },
        class_memberships: Some(vec![ClassMembership { net: active_net, class: missing_class }]),
    }
    .encode()
    .unwrap();
    let review = session.execute(PREVIEW_CSV, &json!({"csv":membership_only})).unwrap();
    assert!(review["acceptance"].is_null(), "{review}");
    let entry = review["unresolved"].as_array().unwrap().first().unwrap();
    assert_eq!(entry["section"], "class_memberships");
    assert_eq!(entry["field"], "class");
    assert_eq!(entry["reference"], missing_class.to_string());
    let msg = entry["message"].as_str().unwrap();
    assert!(msg.contains("Class membership") && msg.contains(&active_net.to_string()) && msg.contains(&missing_class.to_string()), "{msg}");
    assert!(!msg.to_lowercase().contains("board"), "{msg}");

    // Malformed CSV inputs fail decoding cleanly without mutating anything.
    let header = CSV_HEADER.join(",");
    let board_id = board(&session);
    let bad_inputs: &[(&str, &str)] = &[
        ("", "empty"),
        ("wrong,header\r\n", "header"),
        (&format!("{header}\r\nmeta,{board_id},Name,format,pcbcraft-rules-csv/99,,,,,,,\r\n"), "unsupported"),
        (&format!("{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\nunknown_row,,,,,,,,,,,\r\n"), "unknown record_type"),
        (&format!("{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\nboard_value,,,clearance_nm,150000,,,,,,,\r\n"), "missing required"),
        (&format!("{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\nclass_membership,not-a-uuid,,,{power},,,,,,,\r\n"), "invalid UUID"),
        (
            &format!(
                "{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\nmeta,,,sections,net_classes,,,,,,,\r\nclass_membership,{active_net},,,{power},,,,,,,\r\n"
            ),
            "not listed in meta sections",
        ),
        (&format!("{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\n\"unterminated"), "unterminated"),
        (
            &format!(
                "{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\nclass_membership,{active_net},,,{power},,,,,,,\r\nclass_membership,{active_net},,,{power},,,,,,,\r\n"
            ),
            "duplicate class_membership",
        ),
        (&format!("{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},extra,,,,,,\r\n"), "unexpected value"),
    ];
    for &(input, expected) in bad_inputs {
        let err = RuleCsvDocument::decode(input.as_bytes()).unwrap_err();
        assert!(err.to_lowercase().contains(&expected.to_lowercase()), "input={input:?} err={err}");
        let cmd_err = session.execute(PREVIEW_CSV, &json!({"csv":input})).unwrap_err();
        assert!(matches!(cmd_err, CommandError::InvalidParams(_)), "{cmd_err:?}");
    }
    assert!(RuleCsvDocument::decode(b"a\0b").unwrap_err().contains("NUL"));
    assert!(RuleCsvDocument::decode(&vec![b'a'; MAX_BYTES + 1]).unwrap_err().contains("1 MiB"));

    assert_eq!(session.revision(), before_rev);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
}

/// Removing a net's membership from an otherwise empty class that is targeted by another class's
/// pairwise `clearance_to` rule would relax the symmetric pair clearance, so CSV import keeps the
/// membership by default and removes it only when `apply_looser_limits` is set.
#[test]
fn csv_import_protects_membership_targeted_by_incoming_pair_clearance() {
    let mut session = empty();
    let class_a = class(&mut session, "Source", json!({}));
    let class_b = class(&mut session, "Target", json!({}));
    edit(&mut session, net_classes::UPDATE, json!({"class":class_a,"name":"Source","rules":{},"clearance_to":{(class_b.to_string()):800_000}}))
        .unwrap();
    let (_, net_a) = add_net(&mut session, "NET_A", 0);
    let (_, net_b) = add_net(&mut session, "NET_B", 25_400_000);
    bind_net(&mut session, net_a, &[class_a]);
    bind_net(&mut session, net_b, &[class_b]);

    let pair_clearance = |session: &Session| {
        let a_classes: Vec<Uuid> = net_class_ids(session, net_a).into_iter().collect();
        let b_classes: Vec<Uuid> = net_class_ids(session, net_b).into_iter().collect();
        let project = session.project().unwrap();
        let forward = project.resolve_class_clearance(&a_classes, &b_classes, None).unwrap().clearance_nm;
        let reverse = project.resolve_class_clearance(&b_classes, &a_classes, None).unwrap().clearance_nm;
        assert_eq!(forward, reverse);
        forward
    };
    let baseline = session.project().unwrap().resolve_class_clearance(&[], &[], None).unwrap().clearance_nm;
    assert_eq!(pair_clearance(&session), 800_000);
    assert!(baseline < 800_000);

    // Membership-only CSV retaining only `net_a -> class_a`, omitting `net_b -> class_b`.
    let doc = RuleCsvDocument {
        rule_set: RuleSet {
            format: FORMAT.into(),
            name: "Memberships only".into(),
            source_board: board(&session),
            board: None,
            net_classes: None,
            scoped_rules: None,
        },
        class_memberships: Some(vec![ClassMembership { net: net_a, class: class_a }]),
    };
    let csv = doc.encode().unwrap();
    let before = session.snapshot().unwrap();
    let before_rev = session.revision();

    // Without `apply_looser_limits`, removing `net_b`'s membership in `class_b` is kept.
    let review = session.execute(PREVIEW_CSV, &json!({"csv":csv,"remove_missing":true,"apply_looser_limits":false})).unwrap();
    assert!(review["acceptance"].is_string(), "{review}");
    let has_row = |review: &Value, change: &str| {
        review["rows"].as_array().unwrap().iter().any(|r| {
            r["section"] == "class_memberships" && r["id"] == net_b.to_string() && r["field"] == class_b.to_string() && r["change"] == change
        })
    };
    assert!(has_row(&review, "kept"));
    edit(&mut session, IMPORT_CSV, json!({"csv":csv,"remove_missing":true,"apply_looser_limits":false,"acceptance":review["acceptance"]})).unwrap();
    assert_eq!(session.revision(), before_rev);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
    assert_eq!(net_class_ids(&session, net_b), BTreeSet::from([class_b]));
    assert_eq!(pair_clearance(&session), 800_000);

    // With `apply_looser_limits`, `net_b`'s membership in `class_b` is removed and the pair
    // clearance relaxes back to the baseline.
    let review = session.execute(PREVIEW_CSV, &json!({"csv":csv,"remove_missing":true,"apply_looser_limits":true})).unwrap();
    assert!(review["acceptance"].is_string(), "{review}");
    assert!(has_row(&review, "removed"));
    edit(&mut session, IMPORT_CSV, json!({"csv":csv,"remove_missing":true,"apply_looser_limits":true,"acceptance":review["acceptance"]})).unwrap();
    assert_eq!(net_class_ids(&session, net_a), BTreeSet::from([class_a]));
    assert!(net_class_ids(&session, net_b).is_empty());
    assert_eq!(pair_clearance(&session), baseline);
}

/// CSV decoding validates the header and each row's column count as rows are streamed, stopping at
/// the first malformed row without retaining the rest of a 1 MiB file while preserving error text
/// and 1-based line numbers.
#[test]
fn csv_decode_stops_at_first_malformed_row_preserving_errors_and_lines() {
    let header = CSV_HEADER.join(",");
    let expected_header_err = format!("Line 1: expected CSV header \"{header}\".");
    let mut session = empty();
    let board_id = board(&session);

    // 1 MiB newline-only file stops immediately on line 1 with the header error.
    let newline_flood = vec![b'\n'; MAX_BYTES];
    assert_eq!(RuleCsvDocument::decode(&newline_flood).unwrap_err(), expected_header_err);
    let newline_text = "\n".repeat(MAX_BYTES);
    let cmd_err = session.execute(PREVIEW_CSV, &json!({"csv":newline_text})).unwrap_err();
    assert!(matches!(cmd_err, CommandError::InvalidParams(ref msg) if msg.contains(&expected_header_err)), "{cmd_err:?}");

    // Wrong header stops before parsing an unterminated quoted field on line 2.
    assert_eq!(RuleCsvDocument::decode(b"wrong,header\r\n\"unterminated").unwrap_err(), expected_header_err);

    // Valid header followed by newlines filling 1 MiB stops at line 2 with the column-count error.
    let mut header_then_newlines = format!("{header}\n").into_bytes();
    header_then_newlines.resize(MAX_BYTES, b'\n');
    assert_eq!(RuleCsvDocument::decode(&header_then_newlines).unwrap_err(), "Line 2: expected 12 columns, found 1.");

    // Short data row stops before parsing an unterminated quote on the following line.
    let short_then_broken = format!("{header}\r\nmeta,{board_id},Name,format,{CSV_FORMAT},,,,,,,\r\nonly,three,cols\r\n\"unterminated");
    assert_eq!(RuleCsvDocument::decode(short_then_broken.as_bytes()).unwrap_err(), "Line 3: expected 12 columns, found 3.");

    // Too-many-columns row stops before later syntax errors and reports the exact column count.
    let wide_then_broken = format!("{header}\r\n1,2,3,4,5,6,7,8,9,10,11,12,13\r\n\"unterminated");
    assert_eq!(RuleCsvDocument::decode(wide_then_broken.as_bytes()).unwrap_err(), "Line 2: expected 12 columns, found 13.");

    // 1 MiB comma-only rows report exact header/column errors without retaining extra cells.
    let comma_flood = vec![b','; MAX_BYTES];
    assert_eq!(RuleCsvDocument::decode(&comma_flood).unwrap_err(), expected_header_err);
    let mut header_then_commas = format!("{header}\n").into_bytes();
    let comma_count = MAX_BYTES - header_then_commas.len();
    header_then_commas.resize(MAX_BYTES, b',');
    assert_eq!(RuleCsvDocument::decode(&header_then_commas).unwrap_err(), format!("Line 2: expected 12 columns, found {}.", comma_count + 1));

    // Multiline quoted fields advance the 1-based line counter before a later malformed row fails.
    let multiline = format!("{header}\r\nmeta,{board_id},\"Line\nTwo\",format,{CSV_FORMAT},,,,,,,\r\nbad,row\r\n\"unterminated");
    assert_eq!(RuleCsvDocument::decode(multiline.as_bytes()).unwrap_err(), "Line 4: expected 12 columns, found 2.");
}

/// Export a template from `source()`, preview and apply it into another project by explicit
/// references (mixing existing UUID bindings and `{"create":"<name>"}` targets, plus active net
/// slots and board rules), verify the structured per-rule diff and flat rows, confirm existing
/// record names and electrical intent are preserved, confirm one Undo restores the pre-apply
/// project, and confirm re-applying with the resulting UUIDs is an empty-diff no-op.
#[test]
fn template_apply_by_reference_previews_diff_applies_in_one_undo_and_is_idempotent() {
    let mut src = source();
    let (_, src_net) = add_net(&mut src, "SRC_CLK", 0);
    let src_power = named(&src, "Power").id;
    let src_board = board(&src);
    rule(&mut src, "Clock net", json!({"boards":[src_board],"net_classes":[src_power],"nets":[src_net]}));
    let template = src.execute(EXPORT_TEMPLATE, &json!({})).unwrap()["template"].clone();
    let mut src_classes = src.project().unwrap().net_classes().definitions.clone();
    src_classes.sort_by_key(|c| c.id);
    let slot_of_class = |name: &str| src_classes.iter().position(|c| c.name == name).unwrap();
    let power_slot = slot_of_class("Power");
    let signal_slot = slot_of_class("Signal");
    let mut src_rules = src.project().unwrap().design_rules().to_vec();
    src_rules.sort_by_key(|r| r.id);
    let slot_of_rule = |name: &str| src_rules.iter().position(|r| r.name == name).unwrap();
    let everywhere_slot = slot_of_rule("Everywhere");
    let power_here_slot = slot_of_rule("Power here");
    let clock_slot = slot_of_rule("Clock net");

    // Destination project has an existing class with a completely different display name and
    // authored electrical intent, an existing scoped rule with its own name, and an active net.
    let mut dst = empty();
    let dst_power = class(&mut dst, "DestSupplyRail", json!({"clearance_nm":200_000}));
    let intent_target = json!({"kind":"net_class","project":dst.project().unwrap().id(),"class":dst_power});
    let voltage = json!({"working_voltage":{"magnitude":{"value":"48","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}});
    edit(&mut dst, nets::intent::SET, json!({"version":1,"target":intent_target,"intent":voltage})).unwrap();
    let dst_power_intent = dst.project().unwrap().net_classes().get(dst_power).unwrap().authored_intent.clone();
    assert!(!dst_power_intent.is_empty());
    rule(&mut dst, "ExistingGlobalRule", json!({}));
    let dst_existing_rule = dst.project().unwrap().design_rules()[0].id;
    let (_, dst_net) = add_net(&mut dst, "DST_CLK", 0);
    let dst_board = board(&dst);

    let bindings = json!({
        "net_classes": {
            (power_slot.to_string()): dst_power,
            (signal_slot.to_string()): {"create": "DestSignal"}
        },
        "nets": {
            "0": dst_net
        },
        "scoped_rules": {
            (everywhere_slot.to_string()): dst_existing_rule,
            (power_here_slot.to_string()): {"create": "DestPowerHere"},
            (clock_slot.to_string()): {"create": "DestClockRule"}
        }
    });

    let before_snapshot = dst.snapshot().unwrap();
    let before_rev = dst.revision();

    // Preview is read-only and returns explicit slot mapping, flat rows, per-rule diff, and acceptance.
    let preview = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":bindings})).unwrap();
    assert_eq!(dst.revision(), before_rev);
    assert!(Arc::ptr_eq(&dst.snapshot().unwrap(), &before_snapshot));
    assert_eq!(preview["unresolved"], json!([]));
    assert_eq!(preview["errors"], json!([]));
    assert!(preview["acceptance"].is_string(), "{preview}");
    assert_eq!(preview["mapping"]["boards"], json!([{"slot":0,"project":dst_board,"by":"board"}]));
    assert_eq!(preview["mapping"]["nets"], json!([{"slot":0,"project":dst_net,"by":"existing"}]));
    // Existing class retains its destination display name; newly created class has project=null in preview.
    let mapped_classes = preview["mapping"]["net_classes"].as_array().unwrap();
    assert_eq!(mapped_classes[power_slot], json!({"slot":power_slot,"name":"DestSupplyRail","project":dst_power,"by":"existing"}));
    assert_eq!(mapped_classes[signal_slot], json!({"slot":signal_slot,"name":"DestSignal","project":null,"by":"created"}));
    // Structured diff lists board (added), DestSupplyRail (changed), DestSignal (added), and 2 added rules.
    // ExistingGlobalRule matches "Everywhere" identically except name (preserved), so it is unchanged.
    assert_eq!(preview["diff"]["summary"], json!({"added":4,"changed":1,"removed":0}));
    let diff_entries = preview["diff"]["entries"].as_array().unwrap();
    assert_eq!(diff_entries.len(), 5);
    let power_diff = diff_entries.iter().find(|e| e["section"] == "net_classes" && e["id"] == dst_power.to_string()).unwrap();
    assert_eq!(power_diff["change"], "changed");
    assert_eq!(power_diff["name"], "DestSupplyRail");
    // Clearance to the newly created class slot is sanitized to `clearance_to.slot:<signal_slot>` (no stand-in UUID).
    assert!(
        power_diff["fields"].as_array().unwrap().iter().any(|f| f["field"] == format!("clearance_to.slot:{signal_slot}") && f["after"] == 800_000),
        "{power_diff}"
    );
    let signal_diff = diff_entries.iter().find(|e| e["section"] == "net_classes" && e["name"] == "DestSignal").unwrap();
    assert_eq!(signal_diff["change"], "added");
    assert!(signal_diff["id"].is_null());
    assert_eq!(signal_diff["slot"], signal_slot);
    assert!(signal_diff["after"]["id"].is_null());

    // Apply in one Undo step.
    edit(&mut dst, APPLY_TEMPLATE, json!({"template":template,"bindings":bindings,"acceptance":preview["acceptance"]})).unwrap();
    assert_eq!(dst.revision(), before_rev + 1);

    // Existing class preserved its display name and authored electrical intent while adopting template rules.
    let updated_power = dst.project().unwrap().net_classes().get(dst_power).unwrap().clone();
    assert_eq!(updated_power.name, "DestSupplyRail");
    assert_eq!(updated_power.authored_intent, dst_power_intent);
    assert_eq!(updated_power.rules.get(&Property::ClearanceNm), Some(&300_000));
    let created_signal = named(&dst, "DestSignal").clone();
    assert_eq!(updated_power.clearance_to.get(&created_signal.id), Some(&800_000));
    assert_eq!(created_signal.rules.get(&Property::MaxViaDrillNm), Some(&500_000));

    // Existing rule kept its destination name; created rules got real UUIDs and resolved scopes.
    let dst_rules = dst.project().unwrap().design_rules().to_vec();
    assert_eq!(dst_rules.len(), 3);
    assert_eq!(dst_rules.iter().find(|r| r.id == dst_existing_rule).unwrap().name, "ExistingGlobalRule");
    let created_power_here = dst_rules.iter().find(|r| r.name == "DestPowerHere").unwrap();
    let created_clock = dst_rules.iter().find(|r| r.name == "DestClockRule").unwrap();
    assert_eq!(created_power_here.scope.boards.as_deref(), Some(&[dst_board][..]));
    assert_eq!(created_clock.scope.nets.as_deref(), Some(&[dst_net][..]));
    assert_eq!(created_clock.scope.net_classes.as_deref(), Some(&[dst_power][..]));

    // Persistence round-trip succeeds.
    let encoded = encode_documents(dst.snapshot().unwrap()).unwrap();
    decode_documents(&encoded).unwrap();

    // Re-applying the same template bound to the real UUIDs produces an empty diff and adds no Undo step.
    let idempotent_bindings = json!({
        "net_classes": {
            (power_slot.to_string()): dst_power,
            (signal_slot.to_string()): created_signal.id
        },
        "nets": {
            "0": dst_net
        },
        "scoped_rules": {
            (everywhere_slot.to_string()): dst_existing_rule,
            (power_here_slot.to_string()): created_power_here.id,
            (clock_slot.to_string()): created_clock.id
        }
    });
    let after_apply = dst.snapshot().unwrap();
    let rev_after_apply = dst.revision();
    let noop_preview = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":idempotent_bindings})).unwrap();
    assert_eq!(noop_preview["rows"], json!([]));
    assert_eq!(noop_preview["diff"]["entries"], json!([]));
    assert_eq!(noop_preview["diff"]["summary"], json!({"added":0,"changed":0,"removed":0}));
    edit(&mut dst, APPLY_TEMPLATE, json!({"template":template,"bindings":idempotent_bindings,"acceptance":noop_preview["acceptance"]})).unwrap();
    assert_eq!(dst.revision(), rev_after_apply);
    assert!(Arc::ptr_eq(&dst.snapshot().unwrap(), &after_apply));

    // One Undo restores the entire pre-apply project.
    dst.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before_snapshot, &dst.snapshot().unwrap());
}

/// Template apply keeps tighter existing limits by default (reporting `kept` rows with reasons
/// while omitting unchanged fields from `diff`) and loosens or removes missing records only when
/// `apply_looser_limits` / `remove_missing` are requested. Also verifies template diffs never
/// pair newly created classes against removed classes by name.
#[test]
fn template_apply_keeps_tighter_limits_and_handles_remove_missing_without_name_pairing() {
    let mut dst = empty();
    set_board(&mut dst, Values { clearance_nm: 300_000, ..Values::default() }, json!({}));
    let strict_class = class(&mut dst, "Shared", json!({"clearance_nm":400_000}));
    let extra_class = class(&mut dst, "Unused", json!({"clearance_nm":250_000}));
    rule(&mut dst, "StrictRule", json!({}));
    let strict_rule_id = dst.project().unwrap().design_rules()[0].id;

    let template = json!({
        "format": TEMPLATE_FORMAT,
        "board": { "values": Values { clearance_nm: 150_000, ..Values::default() } },
        "net_classes": [
            { "rules": { "clearance_nm": 200_000 } },
            { "rules": { "clearance_nm": 350_000 } }
        ],
        "scoped_rules": []
    });
    // Bind slot 0 -> existing strict_class; create slot 1 with the SAME display name "Unused" as
    // the removed extra_class to prove diff_by_id never pairs them by name.
    let bindings = json!({
        "net_classes": {
            "0": strict_class,
            "1": {"create": "Unused"}
        }
    });

    // Without apply_looser_limits, tighter board/class/rule limits are kept.
    let review =
        dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":bindings,"remove_missing":true,"apply_looser_limits":false})).unwrap();
    assert!(review["acceptance"].is_string(), "{review}");
    let kept = rows(&review, "kept");
    assert!(kept.iter().any(|(field, before, after)| field == "clearance_nm" && before == 300_000 && after == 300_000), "{review}");
    assert!(kept.iter().any(|(field, before, after)| field == "clearance_nm" && before == 400_000 && after == 400_000), "{review}");
    assert!(kept.iter().any(|(field, _, _)| field.is_null()), "missing limiting rule should be kept: {review}");
    // Diff has added "Unused" (slot 1) and removed "Unused" (extra_class), never merged as changed!
    assert_eq!(review["diff"]["summary"], json!({"added":1,"changed":0,"removed":1}), "{review}");
    let entries = review["diff"]["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["change"] == "removed" && e["id"] == extra_class.to_string() && e["name"] == "Unused"));
    assert!(entries.iter().any(|e| e["change"] == "added" && e["id"].is_null() && e["slot"] == 1 && e["name"] == "Unused"));

    // With apply_looser_limits + remove_missing, board/class loosen and the missing limiting rule is removed.
    let looser =
        dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":bindings,"remove_missing":true,"apply_looser_limits":true})).unwrap();
    assert!(looser["acceptance"].is_string(), "{looser}");
    assert_eq!(looser["diff"]["summary"], json!({"added":1,"changed":2,"removed":2}), "{looser}");
    edit(
        &mut dst,
        APPLY_TEMPLATE,
        json!({
            "template": template,
            "bindings": bindings,
            "remove_missing": true,
            "apply_looser_limits": true,
            "acceptance": looser["acceptance"]
        }),
    )
    .unwrap();
    assert_eq!(saved(&dst).values.clearance_nm, 150_000);
    assert_eq!(dst.project().unwrap().net_classes().get(strict_class).unwrap().rules.get(&Property::ClearanceNm), Some(&200_000));
    assert!(dst.project().unwrap().net_classes().get(extra_class).is_none());
    assert!(dst.project().unwrap().design_rules().iter().all(|r| r.id != strict_rule_id));
}

/// Template preview and apply refuse unbound slots, unknown/inactive/duplicate targets, wrong
/// board slot 0, extra unused bindings, in-use class removal, contradictory combined limits,
/// stale revision, tampered or cross-command acceptance digests, oversized payloads, and
/// read-only write attempts — leaving the project unchanged in every case.
#[test]
fn template_apply_refuses_invalid_bindings_unresolved_slots_bad_acceptance_and_read_only() {
    let mut dst = empty();
    let dst_board = board(&dst);
    let power = class(&mut dst, "Power", json!({"clearance_nm":400_000}));
    let (_, active_net) = add_net(&mut dst, "ACTIVE", 0);
    let (retired_label, retired_net) = add_net(&mut dst, "RETIRED", 25_400_000);
    edit(&mut dst, "schematic.delete_net_label", json!({"id":retired_label})).unwrap();
    bind_net(&mut dst, active_net, &[power]);

    let template = json!({
        "format": TEMPLATE_FORMAT,
        "board": { "values": Values { clearance_nm: 250_000, ..Values::default() } },
        "net_classes": [
            { "rules": { "clearance_nm": 250_000 } },
            { "rules": { "clearance_nm": 300_000 } }
        ],
        "scoped_rules": [
            {
                "kind": "clearance_nm",
                "scope": { "boards": [0], "net_classes": [0], "nets": [0] },
                "value_nm": 300_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            }
        ]
    });

    let before = dst.snapshot().unwrap();
    let before_rev = dst.revision();
    let missing_uuid = Uuid::from_u128(0xdead_beef);

    // 1. Omitted bindings -> every class, net, and scoped rule slot is reported unresolved (no name/position guessing).
    let unbound = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template})).unwrap();
    assert!(unbound["acceptance"].is_null(), "{unbound}");
    assert_eq!(unbound["diff"]["entries"], json!([]));
    assert_eq!(unbound["unresolved"].as_array().unwrap().len(), 4, "{unbound}");

    // 2. Duplicate target UUID, retired net, wrong board slot 0, extra unused slot.
    let bad_bindings = json!({
        "boards": { "0": missing_uuid, "1": dst_board },
        "net_classes": { "0": power, "1": power, "2": {"create": "OutOfRange"} },
        "nets": { "0": retired_net },
        "scoped_rules": { "0": missing_uuid }
    });
    let bad_review = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":bad_bindings})).unwrap();
    assert!(bad_review["acceptance"].is_null(), "{bad_review}");
    let msgs: Vec<&str> = bad_review["unresolved"].as_array().unwrap().iter().map(|u| u["message"].as_str().unwrap()).collect();
    assert!(msgs.iter().any(|m| m.contains("board slot 0")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("board slot 1")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("already bound to slot 0")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("net class slot 2")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("missing or inactive")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("design rule")), "{msgs:?}");
    assert!(edit(&mut dst, APPLY_TEMPLATE, json!({"template":template,"bindings":bad_bindings,"acceptance":"0".repeat(64)})).is_err());

    // 3. Removing an in-use class is refused in `errors`.
    let empty_template = json!({"format":TEMPLATE_FORMAT,"net_classes":[],"scoped_rules":[]});
    let in_use = dst.execute(PREVIEW_TEMPLATE, &json!({"template":empty_template,"remove_missing":true})).unwrap();
    assert!(in_use["acceptance"].is_null(), "{in_use}");
    assert!(in_use["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("Power")), "{in_use}");

    // 4. Contradictory combined limit: existing min_track_width_nm=400_000 kept while template sets
    // preferred_track_width_nm=200_000 -> refused in `errors`.
    let tight_width = class(&mut dst, "TightWidth", json!({"min_track_width_nm":400_000}));
    let clash_template = json!({
        "format": TEMPLATE_FORMAT,
        "net_classes": [{ "rules": { "min_track_width_nm": 150_000, "preferred_track_width_nm": 200_000 } }],
        "scoped_rules": []
    });
    let clash = dst.execute(PREVIEW_TEMPLATE, &json!({"template":clash_template,"bindings":{"net_classes":{"0":tight_width}}})).unwrap();
    assert!(clash["acceptance"].is_null(), "{clash}");
    assert!(!clash["errors"].as_array().unwrap().is_empty(), "{clash}");

    // 5. Valid preview: tampered acceptance, cross-command acceptance, and stale revision are refused.
    let good_bindings = json!({
        "net_classes": { "0": power, "1": {"create": "NewClass"} },
        "nets": { "0": active_net },
        "scoped_rules": { "0": {"create": "NewRule"} }
    });
    let good_review = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":good_bindings})).unwrap();
    let acceptance = good_review["acceptance"].as_str().unwrap().to_owned();
    let exported_dst = export(&mut dst);
    let set_review = dst.execute(PREVIEW, &json!({"document":exported_dst})).unwrap();
    let set_acceptance = set_review["acceptance"].as_str().unwrap().to_owned();
    assert_ne!(acceptance, set_acceptance);
    assert!(edit(&mut dst, APPLY_TEMPLATE, json!({"template":template,"bindings":good_bindings,"acceptance":set_acceptance})).is_err());
    assert!(edit(&mut dst, APPLY_TEMPLATE, json!({"template":template,"bindings":good_bindings,"acceptance":"a".repeat(64)})).is_err());
    assert!(
        dst.apply(
            APPLY_TEMPLATE,
            &json!({"template":template,"bindings":good_bindings,"acceptance":acceptance,"expected_revision":dst.revision() + 99})
        )
        .is_err()
    );

    // 6. Malformed bindings (duplicate keys, leading-zero slot key, nil UUID, blank create name, >1 MiB).
    assert!(
        TemplateBindings::decode(br#"{"nets":{"0":"00000000-0000-0000-0000-000000000001","0":"00000000-0000-0000-0000-000000000002"}}"#).is_err()
    );
    assert!(TemplateBindings::decode(br#"{"nets":{"01":"00000000-0000-0000-0000-000000000001"}}"#).is_err());
    assert!(TemplateBindings::decode(br#"{"nets":{"0":"00000000-0000-0000-0000-000000000000"}}"#).is_err());
    assert!(TemplateBindings::decode(br#"{"net_classes":{"0":{"create":"   "}}}"#).is_err());
    let oversized = vec![b' '; MAX_BYTES + 1];
    assert!(TemplateBindings::decode(&oversized).is_err());

    // 7. Read-only session admits preview_template_apply and refuses apply_template with OutOfScope.
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(dst.snapshot().unwrap());
    let ro_preview = reader.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":good_bindings})).unwrap();
    assert_eq!(ro_preview["diff"], good_review["diff"]);
    assert!(matches!(
        reader.apply(
            APPLY_TEMPLATE,
            &json!({"template":template,"bindings":good_bindings,"acceptance":ro_preview["acceptance"],"expected_revision":reader.revision()})
        ),
        Err(CommandError::OutOfScope { command: APPLY_TEMPLATE })
    ));

    // Confirm nothing in `dst` was mutated except the TightWidth setup class created above.
    assert_eq!(dst.revision(), before_rev + 1);
    assert_eq!(dst.project().unwrap().board.rules, before.board.rules);
    assert_eq!(dst.project().unwrap().design_rules().len(), before.design_rules().len());
}

/// Net classes and scoped design rules enforce UUID uniqueness only within their own catalogs, so
/// a valid project can contain a class and a rule with the same UUID. Template preview must keep
/// their reverse slot lookups separate in both `rows` and `diff`, and leave board entries and
/// unbound removals without a `slot`.
#[test]
fn template_apply_keeps_class_and_rule_slots_separate_when_uuids_match() {
    let mut dst = empty();
    let dst_board = board(&dst);
    let shared_id = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
    let removed_class_id = Uuid::from_u128(0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0001);

    // Seed destination via normal rule-set import so both catalogs hold the exact same UUIDs.
    let seed = json!({
        "format": FORMAT,
        "name": "Seed",
        "source_board": dst_board,
        "board": { "values": Values { clearance_nm: 150_000, ..Values::default() } },
        "net_classes": [
            { "id": shared_id, "name": "SharedClass", "rules": { "clearance_nm": 200_000 } },
            { "id": removed_class_id, "name": "RemovedClass", "rules": { "clearance_nm": 180_000 } }
        ],
        "scoped_rules": [
            {
                "id": removed_class_id,
                "name": "RuleSharingRemovedClassId",
                "kind": "min_track_width_nm",
                "scope": {},
                "value_nm": 200_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            },
            {
                "id": shared_id,
                "name": "RuleSharingClassId",
                "kind": "min_track_width_nm",
                "scope": {},
                "value_nm": 250_000,
                "priority": 2,
                "enabled": { "live": true, "full": true }
            }
        ]
    });
    let seed_preview = dst.execute(PREVIEW, &json!({"document":seed})).unwrap();
    edit(&mut dst, IMPORT, json!({"document":seed,"acceptance":seed_preview["acceptance"]})).unwrap();

    // Bind net class slot 0 -> shared_id and scoped rule slot 1 -> shared_id (while rule slot 0
    // binds to removed_class_id, and the class with removed_class_id is left unbound and removed).
    let template = json!({
        "format": TEMPLATE_FORMAT,
        "board": { "values": Values { clearance_nm: 220_000, ..Values::default() } },
        "net_classes": [
            { "rules": { "clearance_nm": 350_000 } }
        ],
        "scoped_rules": [
            {
                "kind": "min_track_width_nm",
                "scope": {},
                "value_nm": 300_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            },
            {
                "kind": "min_track_width_nm",
                "scope": {},
                "value_nm": 450_000,
                "priority": 2,
                "enabled": { "live": true, "full": true }
            }
        ]
    });
    let bindings = json!({
        "net_classes": { "0": shared_id },
        "scoped_rules": { "0": removed_class_id, "1": shared_id }
    });

    let review = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":bindings,"remove_missing":true})).unwrap();
    assert!(review["acceptance"].is_string(), "{review}");

    let row_list = review["rows"].as_array().unwrap();
    let board_row = row_list.iter().find(|r| r["section"] == "board").unwrap();
    assert!(board_row.get("slot").is_none(), "board row must not have a slot: {board_row}");
    let class_change_row = row_list.iter().find(|r| r["section"] == "net_classes" && r["id"] == shared_id.to_string()).unwrap();
    assert_eq!(class_change_row["slot"], 0, "class row must keep slot 0: {class_change_row}");
    let class_remove_row = row_list.iter().find(|r| r["section"] == "net_classes" && r["id"] == removed_class_id.to_string()).unwrap();
    assert!(class_remove_row.get("slot").is_none(), "unbound removed class must have no slot: {class_remove_row}");
    let rule_slot0_row = row_list.iter().find(|r| r["section"] == "scoped_rules" && r["id"] == removed_class_id.to_string()).unwrap();
    assert_eq!(rule_slot0_row["slot"], 0, "{rule_slot0_row}");
    let rule_slot1_row = row_list.iter().find(|r| r["section"] == "scoped_rules" && r["id"] == shared_id.to_string()).unwrap();
    assert_eq!(rule_slot1_row["slot"], 1, "{rule_slot1_row}");

    let entries = review["diff"]["entries"].as_array().unwrap();
    let board_diff = entries.iter().find(|e| e["section"] == "board").unwrap();
    assert!(board_diff.get("slot").is_none(), "board diff must not have a slot: {board_diff}");
    let class_diff = entries.iter().find(|e| e["section"] == "net_classes" && e["id"] == shared_id.to_string()).unwrap();
    assert_eq!(class_diff["slot"], 0, "class diff must keep slot 0: {class_diff}");
    let class_removed_diff = entries.iter().find(|e| e["section"] == "net_classes" && e["id"] == removed_class_id.to_string()).unwrap();
    assert!(class_removed_diff.get("slot").is_none(), "unbound removed class diff must have no slot: {class_removed_diff}");
    let rule_slot0_diff = entries.iter().find(|e| e["section"] == "scoped_rules" && e["id"] == removed_class_id.to_string()).unwrap();
    assert_eq!(rule_slot0_diff["slot"], 0, "{rule_slot0_diff}");
    let rule_slot1_diff = entries.iter().find(|e| e["section"] == "scoped_rules" && e["id"] == shared_id.to_string()).unwrap();
    assert_eq!(rule_slot1_diff["slot"], 1, "{rule_slot1_diff}");
}

/// Preview sanitization must rewrite stand-in UUIDs only in ID and reference positions
/// (`id`, `clearance_to` keys, `parallel_runs` classes, `scope.net_classes`), leaving legal
/// display names untouched even when a display name equals a preview stand-in UUID.
#[test]
fn template_apply_sanitizes_only_reference_positions_and_preserves_uuid_like_names() {
    let mut dst = empty();
    set_board(&mut dst, Values::default(), json!({}));
    let existing_class = class(&mut dst, "Existing", json!({"clearance_nm":200_000}));
    rule(&mut dst, "ExistingScopedRule", json!({}));
    let existing_rule = dst.project().unwrap().design_rules()[0].id;
    let first_stand_in = Uuid::from_u128(0xffff_ffff_ffff_ffff_0000_0000_0000_0001).to_string();
    let second_stand_in = Uuid::from_u128(0xffff_ffff_ffff_ffff_0000_0000_0000_0002).to_string();

    let template = json!({
        "format": TEMPLATE_FORMAT,
        "board": {
            "values": Values::default(),
            "parallel_runs": [
                { "classes": [0, null], "layers": "same", "gap_nm": 300_000, "length_nm": 20_000_000 }
            ]
        },
        "net_classes": [
            { "rules": { "clearance_nm": 250_000 } },
            { "rules": { "clearance_nm": 200_000 }, "clearance_to": { "0": 500_000 } }
        ],
        "scoped_rules": [
            {
                "kind": "min_track_width_nm",
                "scope": { "net_classes": [0] },
                "value_nm": 300_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            },
            {
                "kind": "clearance_nm",
                "scope": {},
                "value_nm": 250_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            },
            {
                "kind": "clearance_nm",
                "scope": { "net_classes": [0] },
                "value_nm": 400_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            }
        ]
    });
    let bindings = json!({
        "net_classes": {
            "0": { "create": first_stand_in },
            "1": existing_class
        },
        "scoped_rules": {
            "0": { "create": first_stand_in },
            "1": { "create": second_stand_in },
            "2": existing_rule
        }
    });

    let preview = dst.execute(PREVIEW_TEMPLATE, &json!({"template":template,"bindings":bindings,"apply_looser_limits":true})).unwrap();
    assert!(preview["acceptance"].is_string(), "{preview}");
    assert_eq!(preview["mapping"]["net_classes"][0]["name"], first_stand_in);
    assert_eq!(preview["mapping"]["scoped_rules"][0]["name"], first_stand_in);
    assert_eq!(preview["mapping"]["scoped_rules"][1]["name"], second_stand_in);

    // Check flat rows: literal UUID-shaped names survive while ID/reference positions sanitize.
    let row_list = preview["rows"].as_array().unwrap();
    let created_class_row = row_list.iter().find(|r| r["section"] == "net_classes" && r["slot"] == 0).unwrap();
    assert!(created_class_row["id"].is_null(), "{created_class_row}");
    assert_eq!(created_class_row["name"], first_stand_in, "{created_class_row}");
    assert!(created_class_row["after"]["id"].is_null(), "{created_class_row}");
    assert_eq!(created_class_row["after"]["name"], first_stand_in, "{created_class_row}");
    assert!(row_list.iter().any(|r| r["section"] == "net_classes" && r["slot"] == 1 && r["field"] == "clearance_to.slot:0"), "{preview}");
    let board_run_row = row_list.iter().find(|r| r["section"] == "board" && r["field"] == "parallel_runs").unwrap();
    assert_eq!(board_run_row["after"]["classes"], json!(["slot:0", null]), "{board_run_row}");
    let rule0_row = row_list.iter().find(|r| r["section"] == "scoped_rules" && r["slot"] == 0).unwrap();
    assert!(rule0_row["after"]["id"].is_null(), "{rule0_row}");
    assert_eq!(rule0_row["after"]["name"], first_stand_in, "{rule0_row}");
    assert_eq!(rule0_row["after"]["scope"]["net_classes"], json!(["slot:0"]), "{rule0_row}");
    let rule1_row = row_list.iter().find(|r| r["section"] == "scoped_rules" && r["slot"] == 1).unwrap();
    assert!(rule1_row["after"]["id"].is_null(), "{rule1_row}");
    assert_eq!(rule1_row["after"]["name"], second_stand_in, "{rule1_row}");
    let rule2_scope_row = row_list.iter().find(|r| r["section"] == "scoped_rules" && r["slot"] == 2 && r["field"] == "scope").unwrap();
    assert_eq!(rule2_scope_row["after"]["net_classes"], json!(["slot:0"]), "{rule2_scope_row}");

    // Check structured diff entries: literal names survive while ID/reference positions sanitize.
    let entries = preview["diff"]["entries"].as_array().unwrap();
    let created_class_diff = entries.iter().find(|e| e["section"] == "net_classes" && e["slot"] == 0).unwrap();
    assert!(created_class_diff["id"].is_null(), "{created_class_diff}");
    assert_eq!(created_class_diff["name"], first_stand_in, "{created_class_diff}");
    assert!(created_class_diff["after"]["id"].is_null(), "{created_class_diff}");
    assert_eq!(created_class_diff["after"]["name"], first_stand_in, "{created_class_diff}");
    let existing_class_diff = entries.iter().find(|e| e["section"] == "net_classes" && e["slot"] == 1).unwrap();
    assert_eq!(existing_class_diff["after"]["clearance_to"]["slot:0"], 500_000, "{existing_class_diff}");
    assert_eq!(existing_class_diff["fields"][0]["field"], "clearance_to.slot:0", "{existing_class_diff}");
    let board_diff = entries.iter().find(|e| e["section"] == "board").unwrap();
    assert_eq!(board_diff["after"]["parallel_runs"][0]["classes"], json!(["slot:0", null]), "{board_diff}");
    assert_eq!(board_diff["fields"][0]["after"]["classes"], json!(["slot:0", null]), "{board_diff}");
    let rule0_diff = entries.iter().find(|e| e["section"] == "scoped_rules" && e["slot"] == 0).unwrap();
    assert!(rule0_diff["after"]["id"].is_null(), "{rule0_diff}");
    assert_eq!(rule0_diff["after"]["name"], first_stand_in, "{rule0_diff}");
    assert_eq!(rule0_diff["after"]["scope"]["net_classes"], json!(["slot:0"]), "{rule0_diff}");
    let rule1_diff = entries.iter().find(|e| e["section"] == "scoped_rules" && e["slot"] == 1).unwrap();
    assert!(rule1_diff["after"]["id"].is_null(), "{rule1_diff}");
    assert_eq!(rule1_diff["after"]["name"], second_stand_in, "{rule1_diff}");
    let rule2_diff = entries.iter().find(|e| e["section"] == "scoped_rules" && e["slot"] == 2).unwrap();
    assert_eq!(rule2_diff["after"]["scope"]["net_classes"], json!(["slot:0"]), "{rule2_diff}");
    let rule2_scope_field = rule2_diff["fields"].as_array().unwrap().iter().find(|f| f["field"] == "scope").unwrap();
    assert_eq!(rule2_scope_field["after"]["net_classes"], json!(["slot:0"]), "{rule2_scope_field}");

    // Apply and confirm the saved project records keep the exact literal display names.
    let apply_params = json!({"template":template,"bindings":bindings,"apply_looser_limits":true,"acceptance":preview["acceptance"]});
    edit(&mut dst, APPLY_TEMPLATE, apply_params).unwrap();
    let applied_class = named(&dst, &first_stand_in);
    assert_ne!(applied_class.id.to_string(), first_stand_in);
    let applied_rules = dst.project().unwrap().design_rules();
    assert!(applied_rules.iter().any(|r| r.name == first_stand_in && r.scope.net_classes.as_deref() == Some(&[applied_class.id][..])));
    assert!(applied_rules.iter().any(|r| r.name == second_stand_in));
    let updated_existing = applied_rules.iter().find(|r| r.id == existing_rule).unwrap();
    assert_eq!(updated_existing.scope.net_classes.as_deref(), Some(&[applied_class.id][..]));
}
