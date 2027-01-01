use super::{Declared, INSPECT, SET};
use crate::persistence::{Documents, ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed};
use crate::{
    CommandError, PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session, net_classes, net_labels,
    nets::{AnchorKind, NetAddress, State},
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Author every fixture object using the existing revision-checked Session path.
fn apply(session: &mut Session, command: &str, mut args: Value) {
    args["expected_revision"] = json!(session.revision());
    session.apply(command, &args).unwrap();
}

/// Add a named singleton and retrieve its already-authored persistent net identity.
fn named_net(session: &mut Session, name: &str, x_nm: i64) -> (NetAddress, String) {
    apply(session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0}));
    let project = session.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == name).unwrap();
    let net = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label.id).unwrap().id;
    (NetAddress { project: project.id(), scope: project.net_scope(), net }, format!("net-label-{}", label.id))
}

#[test]
fn voltage_drop_ignores_a_retired_reference_but_accepts_a_trial_supply() {
    use crate::board::power::{VOLTAGE_DROP, tests::command::drop_command::routed_path};
    let (mut session, source, load, target, _) = routed_path();
    let (reference, label) = named_net(&mut session, "TEST_REF", 50_800_000);
    let mut address = target.clone();
    address.as_object_mut().unwrap().remove("kind");
    let mut intent = volts("48");
    intent["working_voltage"]["reference"] = json!({"kind":"net","address":reference});
    let args = request(&session, &json!({"kind":"net","address":address}), &intent);
    session.apply(SET, &args).unwrap();
    let mut trial = json!({"target":target,"source":source,"loads":[{"target":load,"current":{"value":"0.5","unit":"A"}}],
        "temperature_rise":{"value":"10","unit":"K"}});
    let before = session.execute(VOLTAGE_DROP, &trial).unwrap();
    assert_eq!(before["voltage_drop"]["source_voltage"]["value"], "48");
    apply(&mut session, net_labels::DELETE, json!({"id":label}));
    let result = session.execute(VOLTAGE_DROP, &trial).unwrap();
    let report = &result["voltage_drop"];
    assert_eq!(report["status"], "calculated");
    assert_eq!(report["loads"][0]["drop_v"], before["voltage_drop"]["loads"][0]["drop_v"]);
    assert!(report.get("source_voltage").is_none());
    assert!(report["loads"][0].get("sink_voltage_v").is_none());
    trial["source_voltage"] = json!({"value":"5","unit":"V"});
    let result = session.execute(VOLTAGE_DROP, &trial).unwrap();
    assert_eq!(result["voltage_drop"]["source_voltage"]["provenance"], "request");
    assert!(result["voltage_drop"]["loads"][0]["sink_voltage_v"].is_object());
}

/// Supply project-qualified targets and the revision of their current authoring snapshot.
fn request(session: &Session, target: &Value, intent: &Value) -> Value {
    json!({"version":1,"expected_revision":session.revision(),"target":target,"intent":intent})
}

/// Query authored data through the shared command adapter rather than inspecting private fields.
fn inspect(session: &mut Session, target: &Value) -> Value {
    session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap()["intent"].clone()
}

/// An Earth-referenced DC working voltage with the given exact magnitude.
fn volts(value: &str) -> Value {
    json!({"working_voltage":{"magnitude":{"value":value,"unit":"V"},"basis":"dc","reference":{"kind":"earth"}}})
}

/// A synthetic named net and existing catalog class retain exact values independently. Preview
/// and repeated writes do not publish, while one Undo/Redo restores the complete changed intent.
#[test]
fn authored_electrical_intent_set_read_clear_and_undo() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, _) = named_net(&mut session, "TEST_SUPPLY", 0);
    let (reference, _) = named_net(&mut session, "TEST_RETURN", 25_400_000);
    apply(&mut session, net_classes::CREATE, json!({"name":"Test class","rules":{}}));
    let class = session.project().unwrap().net_classes().definitions[0].id;
    let net_target = json!({"kind":"net","address":address});
    let class_target = json!({"kind":"net_class","project":address.project,"class":class});
    let unset = json!({"working_voltage":null});
    assert_eq!(inspect(&mut session, &net_target), unset);
    assert_eq!(inspect(&mut session, &class_target), unset);
    let values = json!({
        "maximum_continuous_current":{"value":"1.25","unit":"A"}, "allowed_temperature_rise":{"value":"10","unit":"K"},
        "working_voltage":{"magnitude":{"value":"0.000000000000000001","unit":"V"},"basis":"dc","reference":{"kind":"net","address":reference}}
    });
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let undo = session.undo.len();
    let args = request(&session, &net_target, &values);
    let mut preview = args.clone();
    preview["dry_run"] = json!(true);
    assert_eq!(session.apply(SET, &preview).unwrap(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.undo.len(), undo);
    assert_eq!(inspect(&mut session, &net_target), unset);

    assert_eq!(session.apply(SET, &args).unwrap(), revision + 1);
    assert_eq!(session.undo.len(), undo + 1);
    assert_eq!(inspect(&mut session, &net_target), values);
    assert_eq!(inspect(&mut session, &class_target), unset);
    let edited = session.snapshot().unwrap();
    let repeated = request(&session, &net_target, &values);
    assert_eq!(session.apply(SET, &repeated).unwrap(), revision + 1);
    assert!(Arc::ptr_eq(&edited, &session.snapshot().unwrap()));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &net_target), unset);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &net_target), values);

    let class_values = json!({"working_voltage":{"magnitude":{"value":"36.5","unit":"V"},"basis":"peak_ac","reference":{"kind":"earth"}}});
    let args = request(&session, &class_target, &class_values);
    session.execute(SET, &args).unwrap();
    assert_eq!(inspect(&mut session, &class_target), class_values);
    assert_eq!(session.project().unwrap().net_classes().get(class).unwrap().revision, 2);
    apply(&mut session, net_classes::UPDATE, json!({"class":class,"name":"Renamed class","rules":{}}));
    assert_eq!(inspect(&mut session, &class_target), class_values);
    let clear = request(&session, &class_target, &json!({}));
    session.apply(SET, &clear).unwrap();
    assert_eq!(inspect(&mut session, &class_target), unset);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &class_target), class_values);
    assert_eq!(inspect(&mut session, &net_target), values);
}

/// A voltage-only v1 editor can replay, change or clear voltage without owning sizing.
#[test]
fn legacy_voltage_edits_preserve_net_and_class_sizing() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, _) = named_net(&mut session, "SUPPLY", 0);
    apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let class = session.project().unwrap().net_classes().definitions[0].id;
    for target in [json!({"kind":"net","address":address}), json!({"kind":"net_class","project":address.project,"class":class})] {
        let mut expected = volts("12");
        expected["maximum_continuous_current"] = json!({"value":"2","unit":"A"});
        expected["allowed_temperature_rise"] = json!({"value":"10","unit":"K"});
        let args = request(&session, &target, &expected);
        session.apply(SET, &args).unwrap();
        let revision = session.revision();
        let replay = request(&session, &target, &volts("12"));
        assert_eq!(session.apply(SET, &replay).unwrap(), revision);
        for edit in [volts("24"), json!({}), volts("5"), json!({"working_voltage":null})] {
            let args = request(&session, &target, &edit);
            session.apply(SET, &args).unwrap();
            expected["working_voltage"] = edit["working_voltage"].clone();
            assert_eq!(inspect(&mut session, &target), expected);
        }
        let clear = request(&session, &target, &json!({"maximum_continuous_current":null,"allowed_temperature_rise":null}));
        session.apply(SET, &clear).unwrap();
        assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null}));
    }
}

/// Wrong dimensions, unsupported precision, sign, names, references and stale requests have no
/// effect on the command snapshot or either history stack, even while a redo is available.
#[test]
fn authored_electrical_intent_refuses_invalid_or_stale_edits_without_mutation() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, _) = named_net(&mut session, "TEST_NET", 0);
    session.apply("project.rename", &json!({"name":"Later name"})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let target = json!({"kind":"net","address":address});
    let valid = volts("-12");
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let good = request(&session, &target, &valid);
    let mut stale = good.clone();
    stale["expected_revision"] = json!(revision - 1);
    stale["target"] = Value::Null;
    assert_eq!(session.apply(SET, &stale), Err(CommandError::StaleRevision { current: revision }));
    assert_eq!(session.execute(SET, &stale), Err(CommandError::StaleRevision { current: revision }));
    let mut wrong_version = good.clone();
    wrong_version["version"] = json!(2);
    assert!(matches!(session.apply(SET, &wrong_version), Err(CommandError::InvalidParams(_))));
    let mut missing_revision = good.clone();
    missing_revision.as_object_mut().unwrap().remove("expected_revision");
    assert!(matches!(session.apply(SET, &missing_revision), Err(CommandError::InvalidParams(_))));
    for invalid_intent in [
        json!({"maximum_continuous_current":{"value":"0","unit":"A"}}),
        json!({"maximum_continuous_current":{"value":"1","unit":"K"}}),
        json!({"maximum_continuous_current":["1","A"]}),
        json!({"allowed_temperature_rise":{"value":"-1","unit":"K"}}),
        json!({"allowed_temperature_rise":{"value":"0","unit":"K"}}),
        json!({"allowed_temperature_rise":{"value":"1.0","unit":"K"}}),
        json!({"isolation_group":"Test primary"}),
        json!({"working_voltage":{"magnitude":{"value":"1","unit":"A"},"basis":"dc","reference":{"kind":"earth"}}}),
        json!({"working_voltage":{"magnitude":{"value":"1"},"basis":"dc","reference":{"kind":"earth"}}}),
        json!({"working_voltage":{"magnitude":{"value":"0.0000000000000000001","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}}),
        json!({"working_voltage":{"magnitude":{"value":"-1","unit":"V"},"basis":"peak_ac","reference":{"kind":"earth"}}}),
        json!({"working_voltage":{"magnitude":{"value":"1","unit":"V"},"basis":"dc"}}),
        json!({"working_voltage":{"magnitude":{"value":"1","unit":"V"},"basis":"dc","reference":{"kind":"net","address":address}}}),
        json!({"working_voltage":{"magnitude":{"value":"1","unit":"V"},"basis":"dc","reference":{"kind":"net","address":NetAddress { net: Uuid::from_u128(1), ..address }}}}),
        json!({"derived_width":0}),
    ] {
        let bad = request(&session, &target, &invalid_intent);
        assert!(matches!(session.apply(SET, &bad), Err(CommandError::InvalidParams(_))), "{bad}");
    }
    let mut foreign = good.clone();
    foreign["target"]["address"]["project"] = json!(Uuid::nil());
    assert!(matches!(session.apply(SET, &foreign), Err(CommandError::InvalidParams(_))));
    let mut preview = good.clone();
    preview["dry_run"] = json!(true);
    preview["intent"]["working_voltage"]["magnitude"]["unit"] = json!("A");
    assert!(matches!(session.apply(SET, &preview), Err(CommandError::InvalidParams(_))));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    session.apply(SET, &good).unwrap();
    assert_eq!(inspect(&mut session, &target)["working_voltage"], valid["working_voltage"]);
}

/// Display renames do not retarget references. Deleting the reference retains its UUID as
/// authored history; a different target cannot use that retired net for a new reference.
#[test]
fn authored_electrical_intent_reference_survives_rename_and_retirement() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, _) = named_net(&mut session, "TEST_SOURCE", 0);
    let (reference, label) = named_net(&mut session, "TEST_REF", 25_400_000);
    let (other, _) = named_net(&mut session, "TEST_OTHER", 50_800_000);
    let target = json!({"kind":"net","address":address});
    let reference_target = json!({"kind":"net","address":reference});
    let voltage = json!({"magnitude":{"value":"3.3","unit":"V"},"basis":"dc","reference":{"kind":"net","address":reference}});
    let requested = json!({"working_voltage":voltage});
    let args = request(&session, &target, &requested);
    session.apply(SET, &args).unwrap();
    apply(&mut session, net_labels::SET, json!({"id":label,"name":"TEST_REF_RENAMED","style":"local","x_nm":25_400_000,"y_nm":0}));
    assert_eq!(inspect(&mut session, &target)["working_voltage"], voltage);
    apply(&mut session, net_labels::DELETE, json!({"id":label}));
    assert!(matches!(session.project().unwrap().net_registry.record(reference.net).unwrap().state, State::Retired { .. }));
    assert_eq!(inspect(&mut session, &target)["working_voltage"], voltage);
    let args = request(&session, &json!({"kind":"net","address":other}), &requested);
    assert!(matches!(session.apply(SET, &args), Err(CommandError::InvalidParams(_))));
    let args = request(&session, &reference_target, &volts("1"));
    assert!(matches!(session.apply(SET, &args), Err(CommandError::Unavailable(_))));

    let mut keep = requested;
    keep["working_voltage"]["magnitude"]["value"] = json!("4");
    let args = request(&session, &target, &keep);
    session.apply(SET, &args).unwrap();
    assert_eq!(inspect(&mut session, &target)["working_voltage"], keep["working_voltage"]);
}

/// The same net references survive first-board adoption. Only their owner qualification changes;
/// a request with the old scope and a fresh revision is still refused.
#[test]
fn authored_electrical_intent_reference_survives_first_board_adoption() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (source, _) = named_net(&mut session, "TEST_SOURCE", 0);
    let (reference, _) = named_net(&mut session, "TEST_REF", 25_400_000);
    let target = json!({"kind":"net","address":source});
    let requested = json!({"maximum_continuous_current":{"value":"1.25","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"},"working_voltage":{
        "magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":{"kind":"net","address":reference}
    }});
    let args = request(&session, &target, &requested);
    session.apply(SET, &args).unwrap();
    apply(&mut session, crate::board::identity::CREATE_BOARD, json!({}));
    let scope = session.project().unwrap().net_scope();
    assert_ne!(scope, source.scope);
    let moved = json!({"kind":"net","address":NetAddress { scope, ..source }});
    let values = inspect(&mut session, &moved);
    assert_eq!(values["maximum_continuous_current"], requested["maximum_continuous_current"]);
    assert_eq!(values["allowed_temperature_rise"], requested["allowed_temperature_rise"]);
    assert_eq!(values["working_voltage"]["reference"]["address"], json!(NetAddress { scope, ..reference }));
    let stale_scope = request(&session, &target, &requested);
    assert!(matches!(session.apply(SET, &stale_scope), Err(CommandError::InvalidParams(_))));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &target)["working_voltage"], requested["working_voltage"]);
}

/// The header of a project whose intent, if any, declares only voltage.
const CURRENT: &str = "pcbcraft-project/68";
/// The header a current or temperature-rise target selects.
const SIZING: &str = "pcbcraft-project/86";
const CURRENT_INSTANCES: &str = "pcbcraft-instances/12";
const PRE_INTENT_PROJECT: &str = "pcbcraft-project/63";
const PRE_INTENT_INSTANCES: &str = "pcbcraft-instances/10";

/// The reader's refusal of intent records under an older project header.
const INTENT_REFUSAL: &str = "Authored electrical intent requires";

/// Change both headers together so the older board layout reaches the intent check.
fn older_headers(docs: &Documents, instances_path: Option<&str>, project_format: &str, instances_format: &str) -> Documents {
    let older = altered(docs, ENTRY_POINT, |v| v["format"] = json!(project_format));
    match instances_path {
        Some(path) => altered(&older, path, |v| v["format"] = json!(instances_format)),
        None => older,
    }
}

/// Read a production-encoded split document without manufacturing a fixture by hand.
fn document(docs: &Documents, path: &str) -> Value {
    serde_json::from_slice(&docs[path]).unwrap()
}

/// Mutate exactly one encoded document to exercise refusal of mismatched or invalid payloads.
fn altered(docs: &Documents, path: &str, change: impl FnOnce(&mut Value)) -> Documents {
    let mut value = document(docs, path);
    change(&mut value);
    let mut result = docs.clone();
    result.insert(path.into(), serde_json::to_vec(&value).unwrap());
    result
}

/// Check the named compatibility failure, not merely that decoding failed.
fn refused(docs: &Documents, reason: &str) {
    let error = decode_documents(docs).unwrap_err();
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
}

/// Both storage homes select project/86 while a current or rise target exists and return to the
/// base envelope once the last one is cleared. Reopen and migrate
/// pre-intent documents, refuse intent under older headers, and preserve bytes across clear/Undo.
#[test]
fn authored_electrical_intent_native_lazy_round_trip_and_refusals() {
    for board in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        let (source, _) = named_net(&mut session, "TEST_SOURCE", 0);
        let (reference, _) = named_net(&mut session, "TEST_REFERENCE", 25_400_000);
        apply(&mut session, net_classes::CREATE, json!({"name":"Supply class","rules":{}}));
        let class = session.project().unwrap().net_classes().definitions[0].id;
        let class_target = json!({"kind":"net_class","project":source.project,"class":class});
        let net_target = json!({"kind":"net","address":source});
        let path = session.project().unwrap().instances_document_path().unwrap_or_else(|| ENTRY_POINT.into());
        let old = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&old).unwrap()).unwrap(), old);
        assert_eq!(document(&old, ENTRY_POINT)["format"], CURRENT);
        if board {
            assert_eq!(document(&old, &path)["format"], CURRENT_INSTANCES);
            let mixed = altered(&old, ENTRY_POINT, |v| v["format"] = json!(PRE_INTENT_PROJECT));
            refused(&mixed, "unsupported instances format");
        }
        let predecessor = older_headers(&old, board.then_some(path.as_str()), PRE_INTENT_PROJECT, PRE_INTENT_INSTANCES);
        assert_eq!(encode_documents(decode_documents(&predecessor).unwrap()).unwrap(), old);
        let values = json!({"maximum_continuous_current":{"value":"1.25","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"},"working_voltage":{
            "magnitude":{"value":"0","unit":"V"},"basis":"dc","reference":{"kind":"net","address":reference}
        }});
        let args = request(&session, &net_target, &values);
        session.apply(SET, &args).unwrap();
        let net_only = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&net_only, ENTRY_POINT)["format"], SIZING);
        assert_eq!(document(&net_only, ENTRY_POINT)["net_classes"]["format"], "pcbcraft-net-classes/1");
        let old_header = older_headers(&net_only, board.then_some(path.as_str()), "pcbcraft-project/23", "pcbcraft-instances/4");
        refused(&old_header, INTENT_REFUSAL);
        refused(&older_headers(&net_only, board.then_some(path.as_str()), PRE_INTENT_PROJECT, PRE_INTENT_INSTANCES), INTENT_REFUSAL);
        if board {
            assert_eq!(document(&net_only, &path)["format"], CURRENT_INSTANCES);
            for wrong_header in [PRE_INTENT_INSTANCES, "pcbcraft-instances/9"] {
                refused(&altered(&net_only, &path, |v| v["format"] = json!(wrong_header)), "requires pcbcraft-instances/12");
            }
        }
        assert_eq!(encode_documents(decode_documents(&net_only).unwrap()).unwrap(), net_only);
        let clear_intent = json!({"maximum_continuous_current":null,"allowed_temperature_rise":null});
        let clear = request(&session, &net_target, &clear_intent);
        session.apply(SET, &clear).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), old);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), net_only);

        let class_values = json!({"maximum_continuous_current":{"value":"2","unit":"A"},"allowed_temperature_rise":{"value":"20","unit":"K"},"working_voltage":{"magnitude":{"value":"12.5","unit":"V"},"basis":"peak_ac","reference":{"kind":"earth"}}});
        let args = request(&session, &class_target, &class_values);
        session.apply(SET, &args).unwrap();
        let both = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&both, ENTRY_POINT)["net_classes"]["format"], "pcbcraft-net-classes/1");
        for other_catalog in ["pcbcraft-net-classes/2", "pcbcraft-net-classes/4"] {
            refused(&altered(&both, ENTRY_POINT, |v| v["net_classes"]["format"] = json!(other_catalog)), "Unsupported net-class format");
        }
        refused(
            &altered(&both, ENTRY_POINT, |v| {
                v["net_classes"]["definitions"][0]["authored_intent"]["voltage"]["reference"] = json!({"kind":"net","net":Uuid::nil()});
            }),
            "distinct reference",
        );
        for (replacement, reason) in [
            (json!({}), "nonempty"),
            (Value::Null, "invalid type"),
            (json!({"voltage":{"magnitude_volts":"-1","basis":"peak_ac","reference":{"kind":"earth"}}}), "canonical"),
            (json!({"current_a":"0"}), "canonical"),
            (json!({"rise_k":"-1"}), "canonical"),
            (json!({"current_amperes":"1"}), "unknown field `current_amperes`"),
        ] {
            let malformed = altered(&both, &path, |v| {
                let home = if board { v } else { &mut v["schematic_instances"] };
                let net = home["net_registry"]["records"].as_array_mut().unwrap().iter_mut().find(|v| v["id"] == json!(source.net)).unwrap();
                net["authored_intent"] = replacement;
            });
            refused(&malformed, reason);
        }
        let archive = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
        assert_eq!(archive.documents, both);
        assert_eq!(encode_documents(decode_documents(&archive.documents).unwrap()).unwrap(), both);
        session.open_snapshot(decode_documents(&archive.documents).unwrap());
        assert_eq!(inspect(&mut session, &net_target), values);
        assert_eq!(inspect(&mut session, &class_target), class_values);
        let clear = request(&session, &net_target, &clear_intent);
        session.apply(SET, &clear).unwrap();
        let class_only = encode_documents(session.snapshot().unwrap()).unwrap();
        if board {
            assert_eq!(class_only[&path], old[&path]);
        }
        assert_eq!(document(&class_only, ENTRY_POINT)["format"], SIZING);
        refused(&older_headers(&class_only, board.then_some(path.as_str()), "pcbcraft-project/23", "pcbcraft-instances/4"), INTENT_REFUSAL);
        refused(&older_headers(&class_only, board.then_some(path.as_str()), PRE_INTENT_PROJECT, PRE_INTENT_INSTANCES), INTENT_REFUSAL);
        assert_eq!(encode_documents(decode_documents(&class_only).unwrap()).unwrap(), class_only);
        let clear = request(&session, &class_target, &clear_intent);
        session.apply(SET, &clear).unwrap();
        let cleared = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&cleared, ENTRY_POINT)["format"], CURRENT);
        assert_eq!(document(&cleared, ENTRY_POINT)["net_classes"]["format"], "pcbcraft-net-classes/1");
        assert!(document(&cleared, ENTRY_POINT)["net_classes"]["definitions"][0]["authored_intent"].is_null());
        if board {
            assert_eq!(document(&cleared, &path)["format"], CURRENT_INSTANCES);
        }
    }
}

/// Either target alone, on a net or a class, selects project/86. Voltage alone keeps the base header. The header and the targets must agree,
/// and clearing the last target restores the voltage-only project, which an earlier build can read.
#[test]
fn sizing_targets_select_their_own_project_format() {
    use crate::persistence::has_current_write_formats;
    for board in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        let (address, _) = named_net(&mut session, "TEST_SUPPLY", 0);
        apply(&mut session, net_classes::CREATE, json!({"name":"Supply class","rules":{}}));
        let class = session.project().unwrap().net_classes().definitions[0].id;
        for target in [json!({"kind":"net","address":address}), json!({"kind":"net_class","project":address.project,"class":class})] {
            let args = request(&session, &target, &volts("5"));
            session.apply(SET, &args).unwrap();
            let voltage_only = encode_documents(session.snapshot().unwrap()).unwrap();
            assert_eq!(document(&voltage_only, ENTRY_POINT)["format"], CURRENT);
            refused(&altered(&voltage_only, ENTRY_POINT, |v| v["format"] = json!(SIZING)), "requires at least one target");
            for (field, unit) in [("maximum_continuous_current", "A"), ("allowed_temperature_rise", "K")] {
                let mut intent = volts("5");
                intent[field] = json!({"value":"2","unit":unit});
                let args = request(&session, &target, &intent);
                session.apply(SET, &args).unwrap();
                let saved = encode_documents(session.snapshot().unwrap()).unwrap();
                assert_eq!(document(&saved, ENTRY_POINT)["format"], SIZING, "{field}");
                let reopened = decode_documents(&saved).unwrap();
                assert!(has_current_write_formats(&saved, &reopened));
                assert_eq!(encode_documents(reopened).unwrap(), saved);
                for earlier in [CURRENT, "pcbcraft-project/79"] {
                    refused(&altered(&saved, ENTRY_POINT, |v| v["format"] = json!(earlier)), "targets require pcbcraft-project/86");
                }
            }
            let mut cleared = volts("5");
            cleared["maximum_continuous_current"] = Value::Null;
            let args = request(&session, &target, &cleared);
            session.apply(SET, &args).unwrap();
            // Only the revision of an edited class still advances.
            let cleared = encode_documents(session.snapshot().unwrap()).unwrap();
            let mut entry = document(&cleared, ENTRY_POINT);
            let before = document(&voltage_only, ENTRY_POINT);
            entry["net_classes"]["definitions"][0]["revision"] = before["net_classes"]["definitions"][0]["revision"].clone();
            assert_eq!(entry, before);
            assert!(cleared.iter().filter(|(path, _)| *path != ENTRY_POINT).eq(voltage_only.iter().filter(|(path, _)| *path != ENTRY_POINT)));
        }
    }
}

/// Every record that selects an earlier project format stays optional in project/86: comments,
/// a Simulation setup, class drill limits and matching groups are kept beside a sizing target,
/// and removing the target restores the bytes from before it.
#[test]
fn sizing_targets_keep_the_records_of_earlier_project_formats() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (first, _) = named_net(&mut session, "TEST_FIRST", 0);
    let (second, _) = named_net(&mut session, "TEST_SECOND", 25_400_000);
    let target = json!({"kind":"net","address":first});
    let check = |session: &mut Session, format: &str, comments: bool, setup: bool| {
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&before, ENTRY_POINT)["format"], format);
        let args = request(session, &target, &json!({"maximum_continuous_current":{"value":"2","unit":"A"}}));
        session.apply(SET, &args).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        // Clipboard validation drops the registry and its sizing target before encoding.
        let project = session.snapshot().unwrap();
        let mut stripped = (*project).clone();
        stripped.net_registry = Default::default();
        if project.schematic_matching_groups().is_empty() {
            // The schematic-only fixture embeds the registry in project.json.
            let entry_bytes = crate::persistence::omitted_entry_bytes(&project, &stripped).unwrap();
            let registry_bytes = crate::persistence::omitted_instances_bytes(&project, &stripped).unwrap();
            let stripped_docs = encode_documents(std::sync::Arc::new(stripped)).unwrap();
            assert_eq!(entry_bytes + registry_bytes, saved[ENTRY_POINT].len() - stripped_docs[ENTRY_POINT].len());
        }
        let entry = document(&saved, ENTRY_POINT);
        assert_eq!(entry["format"], SIZING);
        assert_eq!(entry["comments"], if comments { json!(true) } else { Value::Null });
        assert_eq!(entry["simulation_setup"], if setup { json!(true) } else { Value::Null });
        assert_eq!(crate::persistence::project_owns_comments(&saved[ENTRY_POINT]), comments);
        assert_eq!(crate::persistence::project_owns_simulation_setup(&saved[ENTRY_POINT]), setup);
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        let args = request(session, &target, &json!({"maximum_continuous_current":null}));
        session.apply(SET, &args).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    };
    check(&mut session, CURRENT, false, false);
    let sheet = session.project().unwrap().sheet_target();
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet.id(),"configuration":{"playback_speed":2.0}}));
    check(&mut session, "pcbcraft-project/74", false, true);
    let comment = json!({"expected_revision":session.revision(),"at":{"x_nm":0,"y_nm":0},"text":"Check this","author":"Ada"});
    session.execute(crate::review_comments::ADD, &comment).unwrap();
    check(&mut session, "pcbcraft-project/79", true, true);
    apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":300_000}}));
    check(&mut session, "pcbcraft-project/84", true, true);
    let member = |net: Uuid| json!({"kind":"net","net":net});
    let group = json!({
        "expected_revision":session.revision(), "name":"Pair",
        "members":[member(first.net), member(second.net)], "reference":member(first.net),
        "tolerance":{"kind":"relative_to_reference","length_nm":1_000_000},
    });
    session.execute(crate::board::matching_groups::CREATE, &group).unwrap();
    check(&mut session, "pcbcraft-project/85", true, true);
}

/// An existing unnumbered net registry does not acquire numbering as a side effect of intent.
/// Clearing the last value returns it to the exact legacy encoding, not a numbered upgrade.
#[test]
fn authored_electrical_intent_on_legacy_net_does_not_adopt_numbers() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (net, _) = named_net(&mut session, "TEST_LEGACY", 0);
    let modern = encode_documents(session.snapshot().unwrap()).unwrap();
    let legacy = altered(&modern, ENTRY_POINT, |v| {
        v["format"] = json!("pcbcraft-project/17");
        v["schematic_instances"]["net_registry"]["records"][0].as_object_mut().unwrap().remove("generated_number");
    });
    session.open_snapshot(decode_documents(&legacy).unwrap());
    let canonical = encode_documents(session.snapshot().unwrap()).unwrap();
    let target = json!({"kind":"net","address":net});
    let auth = request(&session, &target, &volts("0"));
    session.apply(SET, &auth).unwrap();
    assert!(!session.project().unwrap().net_registry.has_generated_numbers());
    let encoded = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&encoded).unwrap());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encoded);
    let clear = request(&session, &target, &json!({}));
    session.apply(SET, &clear).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), canonical);
}

/// Intent records compose with profiles, assigned dimensional classes, parameters and both
/// membership representations in both instance homes without changing their payloads or headers.
#[test]
fn authored_electrical_intent_composes_with_profiles_and_memberships() {
    for board in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        let (net, _) = named_net(&mut session, "TEST_SUPPLY", 0);
        apply(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":50_800_000,"y_nm":0}));
        let part = session.project().unwrap().part_instance_addresses().next().unwrap();
        apply(&mut session, crate::part_groups::CREATE, json!({"name":"Test group"}));
        let group = session.project().unwrap().part_groups().groups[0].id;
        apply(&mut session, crate::part_groups::SET_GROUPS, json!({"part_instance":part,"groups":[group]}));
        apply(&mut session, crate::parameters::SET, json!({"scope":"project","name":"Revision","value":"B"}));
        apply(&mut session, crate::no_connect::SET, json!({"target":{"part":part,"terminal":"2"},"marked":true}));
        apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{"clearance_nm":500000}}));
        let class = session.project().unwrap().net_classes().definitions[0].id;
        apply(
            &mut session,
            crate::nets::SET_CLASSES,
            json!({"target":{"kind":"persistent","project":net.project,"scope":net.scope,"net":net.net},"classes":[class]}),
        );
        if board {
            apply(
                &mut session,
                crate::SET_ASSEMBLY_PROFILE,
                json!({"content":{"revision":1,"name":"Test profile","provenance":{"kind":"authored"},"bottom_side":"viewed_from_top"}}),
            );
        }
        let target = json!({"kind":"net","address":net});
        let intent = volts("5");
        let expanded = session.snapshot().unwrap();
        let path = expanded.instances_document_path();
        for compact in [false, true] {
            let mut before = (*expanded).clone();
            // Use the existing encoding policy switch; the membership data came from commands.
            before.prefer_compact_part_groups = compact;
            session.open_snapshot(Arc::new(before));
            let old = encode_documents(session.snapshot().unwrap()).unwrap();
            assert_eq!(document(&old, ENTRY_POINT)["format"], CURRENT);
            let args = request(&session, &target, &intent);
            session.apply(SET, &args).unwrap();
            let changed = encode_documents(session.snapshot().unwrap()).unwrap();
            let project = document(&changed, ENTRY_POINT);
            let old_project = document(&old, ENTRY_POINT);
            let membership = if compact { "compact_part_group_memberships" } else { "part_group_memberships" };
            assert_eq!(project["format"], CURRENT);
            for field in ["assembly_profiles", "parameters", "components", "net_classes", "part_groups"] {
                assert_eq!(project[field], old_project[field]);
            }
            if let Some(path) = &path {
                let instances = document(&changed, path);
                assert_eq!(instances["format"], document(&old, path)["format"]);
                assert_eq!(instances[membership], document(&old, path)[membership]);
            } else {
                assert_eq!(project["schematic_instances"][membership], old_project["schematic_instances"][membership]);
            }
            session.open_snapshot(decode_documents(&changed).unwrap());
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), changed);
            let clear = request(&session, &target, &json!({}));
            session.apply(SET, &clear).unwrap();
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), old);
        }
    }
}

/// Intent composes with stored differential pairs under the current instance header:
/// net and class intent keep that header and the pair list, the older pair-only project header
/// refuses the records, and clearing the last value restores the exact pair-envelope bytes.
#[test]
fn authored_electrical_intent_composes_with_differential_pairs() {
    for board in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        let (positive, _) = named_net(&mut session, "TEST_P", 0);
        let (negative, _) = named_net(&mut session, "TEST_N", 25_400_000);
        let pair = crate::nets::Pair {
            id: Uuid::from_u128(9000),
            positive: positive.net,
            negative: negative.net,
            name: "TEST".into(),
            state: crate::nets::PairState::Active {},
        };
        let mut project = session.project().unwrap().clone();
        Arc::make_mut(&mut project.net_registry).pairs = Arc::new(vec![Arc::new(pair)]);
        session.change(project).unwrap();
        let path = session.project().unwrap().instances_document_path();
        let home = path.clone().unwrap_or_else(|| ENTRY_POINT.into());
        let pairs = |docs: &Documents| {
            let value = document(docs, &home);
            if path.is_some() { value["net_registry"]["pairs"].clone() } else { value["schematic_instances"]["net_registry"]["pairs"].clone() }
        };
        let old = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&old, ENTRY_POINT)["format"], CURRENT);
        assert!(pairs(&old).as_array().is_some_and(|items| items.len() == 1));

        let target = json!({"kind":"net","address":positive});
        let args = request(&session, &target, &volts("5"));
        session.apply(SET, &args).unwrap();
        let changed = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&changed, ENTRY_POINT)["format"], CURRENT);
        assert_eq!(pairs(&changed), pairs(&old));
        if let Some(path) = &path {
            assert_eq!(document(&changed, path)["format"], crate::persistence::CURRENT_INSTANCES_FORMAT);
        }
        let pair_header = older_headers(&changed, path.as_deref(), "pcbcraft-project/45", "pcbcraft-instances/8");
        refused(&pair_header, INTENT_REFUSAL);
        assert_eq!(encode_documents(decode_documents(&changed).unwrap()).unwrap(), changed);
        let clear = request(&session, &target, &json!({}));
        session.apply(SET, &clear).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), old);

        apply(&mut session, net_classes::CREATE, json!({"name":"Pair class","rules":{}}));
        let class = session.project().unwrap().net_classes().definitions[0].id;
        let class_target = json!({"kind":"net_class","project":positive.project,"class":class});
        let args = request(&session, &class_target, &volts("5"));
        session.apply(SET, &args).unwrap();
        let class_only = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&class_only, ENTRY_POINT)["format"], CURRENT);
        assert_eq!(pairs(&class_only), pairs(&old));
        if let Some(path) = &path {
            assert_eq!(class_only[path], old[path]);
            assert_eq!(document(&class_only, path)["format"], crate::persistence::CURRENT_INSTANCES_FORMAT);
        }
        assert_eq!(encode_documents(decode_documents(&class_only).unwrap()).unwrap(), class_only);
    }
}

/// Authored intent and an active designator lock are both optional records of the current
/// header. Save and reopen preserve both exactly, the older lock-only header refuses the intent,
/// and clearing the intent returns to the exact lock-only bytes.
#[test]
fn authored_electrical_intent_composes_with_designator_locks() {
    for board in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        for x_nm in [0, 25_400_000] {
            apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x_nm,"y_nm":0}));
        }
        let unlocked = encode_documents(session.snapshot().unwrap()).unwrap();
        let (address, _) = named_net(&mut session, "TEST_LOCKED", 50_800_000);
        let lock = |session: &mut Session, locked: bool| {
            apply(session, SET_SYMBOL_FIELDS, json!({"symbol":"symbol-2","reference":"R1","value":"R","designator_locked":locked}));
        };
        lock(&mut session, true);
        let locks_only = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_ne!(locks_only, unlocked);
        assert_eq!(document(&locks_only, ENTRY_POINT)["format"], CURRENT);

        let target = json!({"kind":"net","address":address});
        let args = request(&session, &target, &volts("24"));
        session.apply(SET, &args).unwrap();
        let both = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry = document(&both, ENTRY_POINT);
        assert_eq!(entry["format"], CURRENT);
        assert_eq!(entry["components"][0]["designator_locked"], true);
        let path = session.project().unwrap().instances_document_path();
        if let Some(path) = &path {
            assert_eq!(document(&both, path)["format"], document(&locks_only, path)["format"]);
        }
        let lock_header = older_headers(&both, path.as_deref(), "pcbcraft-project/51", "pcbcraft-instances/4");
        refused(&lock_header, INTENT_REFUSAL);

        let reopened = decode_documents(&both).unwrap();
        assert_eq!(encode_documents(reopened.clone()).unwrap(), both);
        assert_eq!(encode_documents(decode_packed(&encode_packed(reopened.clone()).unwrap()).unwrap().project).unwrap(), both);
        let mut reader = Session::default();
        reader.open_snapshot(reopened);
        assert_eq!(inspect(&mut reader, &target), volts("24"));
        assert!(reader.project().unwrap().components().next().unwrap().designator_locked());

        let clear = request(&session, &target, &json!({}));
        session.apply(SET, &clear).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), locks_only);
        let args = request(&session, &target, &volts("24"));
        session.apply(SET, &args).unwrap();
        lock(&mut session, false);
        let intent_only = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(document(&intent_only, ENTRY_POINT)["format"], CURRENT);
        let intent_project = decode_documents(&intent_only).unwrap();
        assert_eq!(encode_documents(intent_project.clone()).unwrap(), intent_only);
        let mut reader = Session::default();
        reader.open_snapshot(intent_project);
        assert_eq!(inspect(&mut reader, &target), volts("24"));
        assert!(reader.project().unwrap().components().all(|part| !part.designator_locked()));
    }
}

/// A schematic-only project whose one catalog class holds the given authored intent, its target,
/// and the saved documents with the class intent at `net_classes.definitions[0].authored_intent`.
fn class_with_intent(intent: &Value) -> (Session, Value, Documents) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    apply(&mut session, net_classes::CREATE, json!({"name":"Review class","rules":{}}));
    let project = session.project().unwrap();
    let target = json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[0].id});
    let args = request(&session, &target, intent);
    session.apply(SET, &args).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    (session, target, saved)
}

/// Replace one field of the saved class intent, leaving every other document byte unchanged.
fn saved_intent(docs: &Documents, change: impl FnOnce(&mut Value)) -> Documents {
    altered(docs, ENTRY_POINT, |v| change(&mut v["net_classes"]["definitions"][0]["authored_intent"]))
}

/// Earth carries no fields: a saved Earth reference with a leftover `net` is refused on open
/// rather than read as Earth and silently dropped by the next save.
#[test]
fn saved_earth_reference_refuses_extra_fields() {
    let earth = json!({"working_voltage":{"magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}});
    let (_, _, saved) = class_with_intent(&earth);
    assert_eq!(document(&saved, ENTRY_POINT)["net_classes"]["definitions"][0]["authored_intent"]["voltage"]["reference"], json!({"kind":"earth"}));
    for net in [json!(""), json!(Uuid::from_u128(7))] {
        refused(&saved_intent(&saved, |intent| intent["voltage"]["reference"]["net"] = net), "unknown field `net`");
    }
}

/// SET refuses an Earth reference that still carries a net address, without changing the
/// stored reference, revision or history; a plain Earth reference stays valid.
#[test]
fn set_earth_reference_refuses_leftover_address() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, _) = named_net(&mut session, "TEST_SOURCE", 0);
    let (reference, _) = named_net(&mut session, "TEST_REFERENCE", 25_400_000);
    let target = json!({"kind":"net","address":address});
    let voltage = |reference: Value| json!({"working_voltage":{"magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":reference}});
    let named = voltage(json!({"kind":"net","address":reference}));
    let args = request(&session, &target, &named);
    session.apply(SET, &args).unwrap();
    let before = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());

    let leftover = request(&session, &target, &voltage(json!({"kind":"earth","address":reference})));
    assert!(matches!(session.apply(SET, &leftover), Err(CommandError::InvalidParams(_))));
    assert!(matches!(session.execute(SET, &leftover), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
    assert_eq!(inspect(&mut session, &target)["working_voltage"], named["working_voltage"]);

    let earth = voltage(json!({"kind":"earth"}));
    let args = request(&session, &target, &earth);
    session.apply(SET, &args).unwrap();
    assert_eq!(inspect(&mut session, &target)["working_voltage"], earth["working_voltage"]);
}

/// Command records are objects: positional arrays for the target, intent, a voltage, its reference
/// or a quantity are refused without clearing authored values, while `{}` and null properties still clear.
#[test]
fn set_intent_refuses_positional_arrays() {
    let current = volts("3");
    let (mut session, target, _) = class_with_intent(&current);
    let before = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());
    for positional in [
        json!([null]),
        json!({"working_voltage":[{"value":"5","unit":"V"},"dc",{"kind":"earth"}]}),
        json!({"working_voltage":{"magnitude":["5","V"],"basis":"dc","reference":{"kind":"earth"}}}),
        json!({"working_voltage":{"magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":["earth"]}}),
    ] {
        let args = request(&session, &target, &positional);
        assert!(matches!(session.apply(SET, &args), Err(CommandError::InvalidParams(_))), "{positional}");
        assert!(matches!(session.execute(SET, &args), Err(CommandError::InvalidParams(_))), "{positional}");
    }
    let positional_target = json!(["net_class", target["project"], target["class"]]);
    let args = request(&session, &positional_target, &json!({}));
    assert!(matches!(session.apply(SET, &args), Err(CommandError::InvalidParams(_))));
    assert!(matches!(session.execute(INSPECT, &json!({"version":1,"target":positional_target})), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
    assert_eq!(inspect(&mut session, &target), current);

    let nulls = json!({"working_voltage":null});
    let args = request(&session, &target, &nulls);
    session.apply(SET, &args).unwrap();
    assert_eq!(inspect(&mut session, &target), nulls);
    session.apply("edit.undo", &Value::Null).unwrap();
    let args = request(&session, &target, &json!({}));
    session.apply(SET, &args).unwrap();
    assert_eq!(inspect(&mut session, &target), nulls);
}

/// Saved intent, its voltage and its reference use named fields only: positional arrays are refused on open
/// rather than rewritten as objects on save. Duplicate fields stay refused, and sparse objects
/// still round-trip exactly.
#[test]
fn saved_intent_refuses_positional_records() {
    let (_, _, saved) = class_with_intent(&volts("5"));
    let stored = document(&saved, ENTRY_POINT)["net_classes"]["definitions"][0]["authored_intent"].clone();
    assert_eq!(stored, json!({"voltage":{"magnitude_volts":"5","basis":"dc","reference":{"kind":"earth"}}}));
    refused(&saved_intent(&saved, |intent| intent["voltage"] = json!(["5", "dc", {"kind":"earth"}])), "invalid type: sequence");
    refused(&saved_intent(&saved, |intent| *intent = json!([stored["voltage"]])), "invalid type: sequence");
    for reference in [json!(["earth"]), json!(["net", Uuid::from_u128(7)])] {
        refused(&saved_intent(&saved, |intent| intent["voltage"]["reference"] = reference), "invalid type: sequence");
    }

    let entry = String::from_utf8(saved[ENTRY_POINT].clone()).unwrap();
    let key = "\"basis\"";
    assert_eq!(entry.matches(key).count(), 1);
    let mut duplicate = saved.clone();
    duplicate.insert(ENTRY_POINT.into(), entry.replacen(key, &format!("{key}:\"peak_ac\",{key}"), 1).into_bytes());
    refused(&duplicate, "duplicate field `basis`");
}

/// Inspect reports where a working voltage came from and that nothing has verified it. When an
/// owner or reference net retires, the original declaration and reference are retained and
/// flagged for review; Undo, Redo and save/reopen restore the same report, and choosing a
/// current reference clears the flag.
#[test]
fn working_voltage_requirement_reports_source_verification_and_review() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, source_label) = named_net(&mut session, "TEST_SOURCE", 0);
    let (reference, label) = named_net(&mut session, "TEST_REF", 25_400_000);
    let (other, _) = named_net(&mut session, "TEST_OTHER", 50_800_000);
    apply(&mut session, net_classes::CREATE, json!({"name":"Supply class","rules":{}}));
    let class = session.project().unwrap().net_classes().definitions[0].id;
    let target = json!({"kind":"net","address":address});
    let class_target = json!({"kind":"net_class","project":address.project,"class":class});
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let unset = report(&mut session, &target);
    assert_eq!(unset["intent"], json!({"working_voltage":null}));
    assert_eq!(unset["requirement"], Value::Null);
    let declared = json!({"working_voltage":{"magnitude":{"value":"48","unit":"V"},"basis":"dc","reference":{"kind":"net","address":reference}}});
    let args = request(&session, &target, &declared);
    session.apply(SET, &args).unwrap();
    let current = json!({"source":"authored_on_net","verification":"unverified","review":"current","reasons":[]});
    assert_eq!(report(&mut session, &target)["requirement"], current);
    let args = request(&session, &class_target, &volts("48"));
    session.apply(SET, &args).unwrap();
    let class_report = report(&mut session, &class_target)["requirement"].clone();
    assert_eq!(class_report, json!({"source":"authored_on_net_class","verification":"unverified","review":"current","reasons":[]}));

    apply(&mut session, net_labels::DELETE, json!({"id":label}));
    let flagged = report(&mut session, &target);
    assert_eq!(flagged["intent"], declared);
    let review = json!({"source":"authored_on_net","verification":"unverified","review":"needs_review","reasons":["reference_retired"]});
    assert_eq!(flagged["requirement"], review);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    let reopened = report(&mut reader, &target);
    assert_eq!((&reopened["intent"], &reopened["requirement"]), (&declared, &review));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], review);

    let mut replaced = declared.clone();
    replaced["working_voltage"]["reference"]["address"] = json!(other);
    let args = request(&session, &target, &replaced);
    session.apply(SET, &args).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["intent"], declared);

    apply(&mut session, net_labels::DELETE, json!({"id":source_label}));
    let orphaned = report(&mut session, &target);
    assert_eq!(orphaned["intent"], declared);
    assert_eq!(orphaned["requirement"]["reasons"], json!(["net_retired", "reference_retired"]));
    let args = request(&session, &target, &volts("5"));
    let before = session.snapshot().unwrap();
    assert!(matches!(session.apply(SET, &args), Err(CommandError::Unavailable(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let revision = session.revision();
    let args = request(&session, &target, &json!({}));
    session.apply(SET, &args).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let cleared = report(&mut session, &target);
    assert_eq!((&cleared["intent"], &cleared["requirement"]), (&json!({"working_voltage":null}), &Value::Null));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["intent"], declared);
}

/// Place unnamed resistor terminals through the shared command path, as the registry tests do.
fn pin_circuit(count: usize) -> (Session, Vec<Value>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let mut pins = Vec::new();
    for index in 0..count {
        apply(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":index as i64*25_400_000,"y_nm":0}));
        pins.push(json!({"symbol":session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"}));
    }
    (session, pins)
}

/// Connect two terminals and return the new wire ID.
fn wire(session: &mut Session, a: &Value, b: &Value) -> String {
    apply(session, crate::CONNECT_PINS, json!({"from":a,"to":b}));
    session.project().unwrap().wires().last().unwrap().id()
}

/// Promote the network of one terminal and return its persistent net target. Connecting pins
/// already numbers the net and promotion is idempotent, so the identity is the active record on
/// the terminal's network, found as the registry tests find it.
fn promoted(session: &mut Session, pin: &Value) -> Value {
    apply(session, crate::nets::PROMOTE, json!({"anchor":pin}));
    let project = session.project().unwrap();
    let graph = crate::nets::graph::Graph::build(project).unwrap();
    let network = graph.network(&graph.target(project.sheet_target(), pin).unwrap());
    let net = project
        .net_registry
        .records
        .iter()
        .find(|record| matches!(record.state, State::Active {}) && graph.network(&record.primary) == network)
        .unwrap()
        .id;
    json!({"kind":"net","address":NetAddress { project: project.id(), scope: project.net_scope(), net }})
}

/// A split that keeps the owning net's UUID on one branch, an ambiguous split and a merge all
/// flag the declaration for review with the original value. Saving it again after review
/// records the current split history; the flag survives Undo, save and reopen.
#[test]
fn working_voltage_review_flags_split_ambiguous_split_and_merge() {
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let review = |reasons: Value| json!({"source":"authored_on_net","verification":"unverified","review":"needs_review","reasons":reasons});
    let current = json!({"source":"authored_on_net","verification":"unverified","review":"current","reasons":[]});

    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    let net: Uuid = serde_json::from_value(target["address"]["net"].clone()).unwrap();
    let args = request(&session, &target, &volts("48"));
    session.apply(SET, &args).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    assert!(!entry.to_string().contains("splits_seen"), "an unsplit declaration keeps its saved shape");

    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    let project = session.project().unwrap();
    assert!(matches!(project.net_registry.record(net).unwrap().state, State::Active {}), "one branch keeps the UUID");
    assert_eq!(project.net_registry.records.iter().filter(|record| record.lineage.iter().any(|source| source.net == Some(net))).count(), 1);
    let split = report(&mut session, &target);
    assert_eq!(split["intent"], volts("48"));
    assert_eq!(split["requirement"], review(json!(["net_split"])));
    assert_eq!(session.project().unwrap().net_dc_volts(net), None);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(report(&mut reader, &target)["requirement"], review(json!(["net_split"])));

    let revision = session.revision();
    let args = request(&session, &target, &volts("48"));
    session.apply(SET, &args).unwrap();
    assert_eq!(session.revision(), revision + 1, "saving after review is one step");
    assert_eq!(report(&mut session, &target)["requirement"], current);
    let args = request(&session, &target, &volts("48"));
    session.apply(SET, &args).unwrap();
    assert_eq!(session.revision(), revision + 1, "an unchanged reviewed declaration is a no-op");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(report(&mut reader, &target)["requirement"], current);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_split"])));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);

    wire(&mut session, &pins[1], &pins[2]);
    assert!(matches!(session.project().unwrap().net_registry.record(net).unwrap().state, State::Retired { .. }));
    let merged = report(&mut session, &target);
    assert_eq!(merged["intent"], volts("48"));
    assert_eq!(merged["requirement"], review(json!(["net_merged"])));

    let (mut session, pins) = pin_circuit(6);
    wire(&mut session, &pins[0], &pins[1]);
    let target = promoted(&mut session, &pins[0]);
    wire(&mut session, &pins[0], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    wire(&mut session, &pins[0], &pins[4]);
    wire(&mut session, &pins[4], &pins[5]);
    let args = request(&session, &target, &volts("12"));
    session.apply(SET, &args).unwrap();
    let selected = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    apply(&mut session, crate::DELETE_ITEMS, json!({"items":selected}));
    let ambiguous = report(&mut session, &target);
    assert_eq!(ambiguous["intent"], volts("12"));
    assert_eq!(ambiguous["requirement"], review(json!(["net_ambiguous"])));
}

/// Choosing a branch of an ambiguous split restores the original UUID without deleting the
/// conductors or moving declarations off the provisional identity.
#[test]
fn working_voltage_distinguishes_resolved_owner_and_reference_from_removal() {
    let (mut session, pins) = pin_circuit(6);
    wire(&mut session, &pins[0], &pins[1]);
    let source = promoted(&mut session, &pins[0]);
    wire(&mut session, &pins[0], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    wire(&mut session, &pins[0], &pins[4]);
    wire(&mut session, &pins[4], &pins[5]);
    let selected = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    apply(&mut session, crate::DELETE_ITEMS, json!({"items":selected}));
    let provisional = promoted(&mut session, &pins[2]);
    let symbol = pins[2]["symbol"].as_str().unwrap();
    let branch_symbol = session.project().unwrap().symbols().iter().find(|part| part.id() == symbol).unwrap();
    let at = branch_symbol.pins()[branch_symbol.unit_definition().pin_index("1").unwrap()];
    apply(&mut session, net_labels::ADD, json!({"name":"RESOLUTION_BRANCH","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    assert_eq!(promoted(&mut session, &pins[2]), provisional);
    apply(&mut session, net_classes::CREATE, json!({"name":"Review class","rules":{}}));
    let class = session.project().unwrap().net_classes().definitions[0].id;
    let class_target = json!({"kind":"net_class","project":provisional["address"]["project"],"class":class});
    let branch_intent = volts("12");
    let mut class_intent = volts("48");
    class_intent["working_voltage"]["reference"] = json!({"kind":"net","address":provisional["address"]});
    for (target, intent) in [(&provisional, &branch_intent), (&class_target, &class_intent)] {
        let args = request(&session, target, intent);
        session.apply(SET, &args).unwrap();
    }
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    for target in [&provisional, &class_target] {
        assert_eq!(report(&mut session, target)["requirement"]["review"], "current");
    }

    apply(&mut session, crate::nets::RESOLVE_AMBIGUITY, json!({"net":source["address"]["net"],"anchor":pins[2]}));
    assert_eq!(promoted(&mut session, &pins[2]), source);
    assert_eq!(inspect(&mut session, &source), json!({"working_voltage":null}));
    let check = |session: &mut Session| {
        for (target, intent, reason, authored_on) in [
            (&provisional, &branch_intent, "net_resolved", "authored_on_net"),
            (&class_target, &class_intent, "reference_resolved", "authored_on_net_class"),
        ] {
            let result = report(session, target);
            assert_eq!(&result["intent"], intent);
            assert_eq!(result["requirement"], json!({"source":authored_on,"verification":"unverified","review":"needs_review","reasons":[reason]}));
        }
    };
    check(&mut session);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    check(&mut reader);

    let mut repointed = class_intent;
    repointed["working_voltage"]["reference"]["address"] = source["address"].clone();
    let args = request(&session, &class_target, &repointed);
    session.apply(SET, &args).unwrap();
    assert_eq!(report(&mut session, &class_target)["requirement"]["review"], "current");
}

/// Command net addresses and their scopes are objects: a positional address or scope for the
/// target or the reference is refused without changing the declaration, revision or history.
#[test]
fn set_intent_refuses_positional_net_addresses_and_scopes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let (address, _) = named_net(&mut session, "TEST_SOURCE", 0);
    let (reference, _) = named_net(&mut session, "TEST_REFERENCE", 25_400_000);
    let target = json!({"kind":"net","address":address});
    let voltage = |reference: Value| json!({"working_voltage":{"magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":reference}});
    let declared = voltage(json!({"kind":"net","address":reference}));
    let args = request(&session, &target, &declared);
    session.apply(SET, &args).unwrap();
    let before = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());
    let positional =
        |a: NetAddress| [json!([a.project, a.scope, a.net]), json!({"project":a.project,"scope":[a.scope.kind, a.scope.id],"net":a.net})];
    for address in positional(address) {
        let positional_target = json!({"kind":"net","address":address});
        let args = request(&session, &positional_target, &declared);
        assert!(matches!(session.apply(SET, &args), Err(CommandError::InvalidParams(_))), "{address}");
        let query = json!({"version":1,"target":positional_target});
        assert!(matches!(session.execute(INSPECT, &query), Err(CommandError::InvalidParams(_))), "{address}");
    }
    for address in positional(reference) {
        let args = request(&session, &target, &voltage(json!({"kind":"net","address":address})));
        assert!(matches!(session.apply(SET, &args), Err(CommandError::InvalidParams(_))), "{address}");
        assert!(matches!(session.execute(SET, &args), Err(CommandError::InvalidParams(_))), "{address}");
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
    assert_eq!(inspect(&mut session, &target), declared);
}

/// A saved split baseline can lag the registry, which reopens as a pending review, but it can
/// never exceed the branches the registry's lineage records: a larger count would hide a later
/// split. Class owners have no lineage, and an Earth reference has none either.
#[test]
fn saved_split_baselines_cannot_exceed_registry_lineage() {
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    let net: Uuid = serde_json::from_value(target["address"]["net"].clone()).unwrap();
    let args = request(&session, &target, &volts("48"));
    session.apply(SET, &args).unwrap();
    let baseline = |docs: &Documents, splits: u32| {
        altered(docs, ENTRY_POINT, |v| {
            let records = v["schematic_instances"]["net_registry"]["records"].as_array_mut().unwrap();
            let record = records.iter_mut().find(|record| record["id"] == json!(net)).unwrap();
            record["authored_intent"]["voltage"]["net_splits_seen"] = json!(splits);
        })
    };
    let reason = "more net splits than the local net registry";
    let unsplit = encode_documents(session.snapshot().unwrap()).unwrap();
    refused(&baseline(&unsplit, 1), reason);

    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    let split = encode_documents(session.snapshot().unwrap()).unwrap();
    for (splits, review) in [(0, "needs_review"), (1, "current")] {
        let mut reader = Session::default();
        reader.open_snapshot(decode_documents(&baseline(&split, splits)).unwrap());
        assert_eq!(report(&mut reader, &target)["requirement"]["review"], review, "{splits}");
    }
    refused(&baseline(&split, 2), reason);

    let (_, _, saved) = class_with_intent(&volts("5"));
    for field in ["net_splits_seen", "reference_splits_seen"] {
        refused(&saved_intent(&saved, |intent| intent["voltage"][field] = json!(1)), reason);
    }
    refused(&saved_intent(&saved, |intent| intent["sizing_net_splits_seen"] = json!(1)), "canonical values");
    let (_, _, sizing_class) =
        class_with_intent(&json!({"maximum_continuous_current":{"value":"2","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"}}));
    refused(&saved_intent(&sizing_class, |intent| intent["sizing_net_splits_seen"] = json!(1)), reason);
}

/// A sizing-only declaration tracks owner split review without a voltage. Adding voltage via a
/// legacy voltage-only save marks the new voltage current for ERC while keeping sizing flagged
/// until a sizing-aware save reviews it.
#[test]
fn current_only_declaration_tracks_split_review_without_a_voltage() {
    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    let net: Uuid = serde_json::from_value(target["address"]["net"].clone()).unwrap();
    let intent = json!({"maximum_continuous_current":{"value":"2","unit":"A"},"allowed_temperature_rise":{"value":"12","unit":"K"}});
    let args = request(&session, &target, &intent);
    session.apply(SET, &args).unwrap();
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    let query = json!({"version":1,"target":target});
    let report = session.execute(INSPECT, &query).unwrap();
    assert_eq!(report["target"], target);
    assert_eq!(report["requirement"]["reasons"], json!(["net_split"]));
    let legacy = request(&session, &target, &volts("12"));
    session.apply(SET, &legacy).unwrap();
    let project = session.project().unwrap();
    assert_eq!(project.declared_voltage(net), Declared::Voltage { volts: "12".into(), peak: false, reference: None });
    assert!(project.net_registry.record(net).unwrap().authored_intent.needs_width_review(project, net));
    assert_eq!(session.execute(INSPECT, &query).unwrap()["requirement"]["reasons"], json!(["net_split"]));
    let args = request(&session, &target, &intent);
    session.apply(SET, &args).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());
    let reopened = session.project().unwrap();
    assert_eq!(reopened.declared_voltage(net), Declared::Missing);
    assert!(!reopened.net_registry.record(net).unwrap().authored_intent.needs_width_review(reopened, net));
    assert_eq!(session.execute(INSPECT, &query).unwrap()["requirement"]["review"], "current");
    wire(&mut session, &pins[1], &pins[2]);
    let merged = session.execute(INSPECT, &query).unwrap();
    assert_eq!(merged["requirement"]["reasons"], json!(["net_merged"]));
    assert_eq!(merged["intent"]["maximum_continuous_current"], intent["maximum_continuous_current"]);
}

/// Resubmitting voltage from a v1 voltage-only client after an active net splits restores
/// `declared_voltage` for ERC while preserving authored sizing and its pending width review.
/// Reopening, Undo/Redo, idempotent replay and a full sizing-aware review all stay consistent.
#[test]
fn legacy_voltage_resubmit_restores_declared_voltage_after_split_without_clearing_sizing_review() {
    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    let net: Uuid = serde_json::from_value(target["address"]["net"].clone()).unwrap();
    let query = json!({"version":1,"target":target});
    let mut full = volts("12");
    full["maximum_continuous_current"] = json!({"value":"2","unit":"A"});
    full["allowed_temperature_rise"] = json!({"value":"12","unit":"K"});
    let args = request(&session, &target, &full);
    session.apply(SET, &args).unwrap();

    // Before the split both voltage and sizing are current.
    let initial = session.project().unwrap();
    let expected_voltage = Declared::Voltage { volts: "12".into(), peak: false, reference: None };
    assert_eq!(initial.declared_voltage(net), expected_voltage);
    assert!(!initial.net_registry.record(net).unwrap().authored_intent.needs_width_review(initial, net));

    // Splitting the active net flags both voltage and sizing for review.
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    let split_project = session.project().unwrap();
    assert_eq!(split_project.declared_voltage(net), Declared::Unclear);
    assert!(split_project.net_registry.record(net).unwrap().authored_intent.needs_width_review(split_project, net));
    assert_eq!(session.execute(INSPECT, &query).unwrap()["requirement"]["reasons"], json!(["net_split"]));

    // A v1 voltage-only resubmit restores declared_voltage for ERC while keeping sizing flagged.
    let before_resubmit = session.revision();
    let legacy = request(&session, &target, &volts("12"));
    assert_eq!(session.apply(SET, &legacy).unwrap(), before_resubmit + 1);
    let after_legacy = session.snapshot().unwrap();
    assert_eq!(after_legacy.declared_voltage(net), expected_voltage);
    assert!(after_legacy.net_registry.record(net).unwrap().authored_intent.needs_width_review(&after_legacy, net));
    let inspected = session.execute(INSPECT, &query).unwrap();
    assert_eq!(inspected["intent"], full);
    assert_eq!(inspected["requirement"]["reasons"], json!(["net_split"]));

    // Replaying the same voltage-only payload is now a strict no-op.
    let replay = request(&session, &target, &volts("12"));
    assert_eq!(session.apply(SET, &replay).unwrap(), before_resubmit + 1);
    assert!(Arc::ptr_eq(&after_legacy, &session.snapshot().unwrap()));

    // Persistence preserves the independent voltage (reviewed) and sizing (unreviewed) baselines.
    let saved = encode_documents(after_legacy.clone()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    let reopened = reader.project().unwrap();
    assert_eq!(reopened.declared_voltage(net), expected_voltage);
    assert!(reopened.net_registry.record(net).unwrap().authored_intent.needs_width_review(reopened, net));
    assert_eq!(reader.execute(INSPECT, &query).unwrap()["requirement"]["reasons"], json!(["net_split"]));

    // A saved sizing baseline above registry lineage is still refused.
    let too_high = altered(&saved, ENTRY_POINT, |v| {
        let records = v["schematic_instances"]["net_registry"]["records"].as_array_mut().unwrap();
        let record = records.iter_mut().find(|record| record["id"] == json!(net)).unwrap();
        record["authored_intent"]["sizing_net_splits_seen"] = json!(2);
    });
    refused(&too_high, "more net splits than the local net registry");

    // Undo restores the unreviewed voltage state; Redo restores declared_voltage again.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().declared_voltage(net), Declared::Unclear);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().declared_voltage(net), expected_voltage);

    // A sizing-aware resubmit reviews sizing too, clearing width review and inspect status.
    let reviewed = request(&session, &target, &full);
    session.apply(SET, &reviewed).unwrap();
    let saved_current = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&saved_current).unwrap());
    let current = session.project().unwrap();
    assert_eq!(current.declared_voltage(net), expected_voltage);
    assert!(!current.net_registry.record(net).unwrap().authored_intent.needs_width_review(current, net));
    assert_eq!(session.execute(INSPECT, &query).unwrap()["requirement"]["review"], "current");
}
