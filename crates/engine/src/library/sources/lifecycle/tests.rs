use super::*;
use crate::{
    PLACE_RESISTOR, PLACE_SYMBOL, Session,
    authoring::{Item, Kind as DraftKind, publishing},
    library::sources::{Catalog, Documents, Kind, LOAD, NativeSource, PartDefinition, part_digest, symbol_digest},
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Build the target through the native authoring encoder and assertions through their own codec.
fn source() -> (Documents, Assertion, Assertion) {
    source_for(Arc::new(Item::new(DraftKind::Symbol).unwrap()))
}

/// Publish one authored symbol draft and two assertions about it.
fn source_for(item: Arc<Item>) -> (Documents, Assertion, Assertion) {
    let manifest = publishing::new_library("lifecycle-demo", "Lifecycle demo", "MIT OR Apache-2.0").unwrap();
    let native = publishing::prepare(item, &manifest, 0, None, false).unwrap();
    let symbol = native.item().symbol().unwrap();
    let draft = Assertion {
        format: FORMAT.into(),
        address: Reference { library: symbol.library.clone(), id: "drawing-assessment".into(), revision: 1 },
        target: Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() },
        scheme: Policy::standard().scheme,
        state: "draft".into(),
        reason: "Pending drawing review".into(),
        provenance: Provenance { publisher: "Lifecycle demo".into() },
    };
    let mut released = draft.clone();
    released.address.revision = 2;
    released.state = "released".into();
    released.reason = "Drawing review completed".into();
    let mut documents = native.documents().clone();
    documents.insert("library.json".into(), manifest);
    documents.insert("lifecycle-assertions/drawing-assessment.r1.json".into(), draft.encode().unwrap());
    documents.insert("lifecycle-assertions/drawing-assessment.r2.json".into(), released.encode().unwrap());
    (documents, draft, released)
}

/// Address the exact assertion and its selection digest with the current live project revision.
fn params(session: &Session, assertion: &Assertion) -> Value {
    let address = &assertion.address;
    json!({"library":address.library,"assertion":address.id,"assertion_revision":address.revision,
        "expected_revision":session.revision(),"digest":assertion.digest().unwrap()})
}

/// Load a native source into a synthetic project, then place one exact revision through the shared command.
fn placed() -> (Session, Documents, Assertion, Assertion) {
    let (documents, draft, released) = source();
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    let key = &draft.target;
    let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
        "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":0,"y_nm":0}),
        )
        .unwrap();
    (session, documents, draft, released)
}

/// A preview does not mutate; each adoption is one undo step and the offline round trip preserves exact state and bytes.
#[test]
fn assessment_round_trips_offline_and_adopts_in_one_undo_step() {
    let (mut session, _, draft, released) = placed();
    let starting = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&starting["project.json"]).unwrap();
    assert_eq!(entry["format"], CURRENT);
    assert!(!starting.contains_key("library/lifecycle.json"));
    let pre_revision = session.revision();
    let mut preview = params(&session, &draft);
    preview["dry_run"] = json!(true);
    let result = session.execute(ADOPT, &preview).unwrap();
    assert_eq!(result["disposition_after"], "draft");
    assert_eq!(session.revision(), pre_revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), starting);
    session.execute(ADOPT, &params(&session, &draft)).unwrap();
    let draft_files = encode_documents(session.snapshot().unwrap()).unwrap();
    let draft_entry: Value = serde_json::from_slice(&draft_files["project.json"]).unwrap();
    assert_eq!(draft_entry["format"], CURRENT);
    assert!(draft_files.contains_key("library/lifecycle.json"));
    let changed = session.execute(ADOPT, &params(&session, &released)).unwrap();
    assert_eq!(changed["before"]["revision"], 1);
    assert_eq!(changed["after"]["revision"], 2);
    assert_eq!(changed["disposition_after"], "released");
    assert_eq!(session.revision(), pre_revision + 2);
    assert_eq!(session.execute(ADOPT, &params(&session, &released)).unwrap()["changed"], false);
    let released_files = encode_documents(session.snapshot().unwrap()).unwrap();
    for (path, bytes) in &starting {
        if path != crate::persistence::ENTRY_POINT {
            assert_eq!(&released_files[path], bytes, "unrelated document {path}");
        }
    }
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), draft_files);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), starting);
    session.apply("edit.redo", &Value::Null).unwrap();
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), released_files);
    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&released_files).unwrap());
    assert!(offline.libraries().lifecycle_assertion(&released.address).unwrap_err().contains("unavailable"));
    assert_eq!(offline.execute(INSPECT, &json!({})).unwrap()["assessments"][0]["disposition"], "released");
    assert_eq!(encode_documents(offline.snapshot().unwrap()).unwrap(), released_files);
    let packed = crate::persistence::encode_packed_documents(released_files.clone()).unwrap();
    assert_eq!(crate::persistence::decode_packed(&packed).unwrap().documents, released_files);
}

/// Snapshot the revision, history root and undo/redo flags to assert refused edits touch none of them.
fn history_state(session: &Session) -> (u64, u64, bool, bool) {
    let inspected = session.inspect();
    (session.revision(), session.history_root_revision(), inspected["can_undo"].as_bool().unwrap(), inspected["can_redo"].as_bool().unwrap())
}

/// Publisher refresh can expose more information but may not change a pin or overwrite immutable assertion bytes.
#[test]
fn conflict_and_stale_selection_do_not_replace_a_pinned_assertion() {
    let (mut session, mut documents, draft, mut released) = placed();
    let pre_adopt = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut stale = params(&session, &released);
    session.apply(ADOPT, &params(&session, &draft)).unwrap();
    assert_eq!(session.execute(LOOKUP, &params_for_lookup(&released)).unwrap()["digest"], released.digest().unwrap());
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let before_history = history_state(&session);
    assert!(session.execute(ADOPT, &stale).unwrap_err().to_string().contains("project changed"));
    assert_eq!(history_state(&session), before_history);
    stale["expected_revision"] = json!(session.revision());
    stale["digest"] = json!("0".repeat(64));
    assert!(session.execute(ADOPT, &stale).unwrap_err().to_string().contains("content changed"));
    assert_eq!(history_state(&session), before_history);
    released.state = "obsolete".into();
    documents.insert("lifecycle-assertions/drawing-assessment.r2.json".into(), released.encode().unwrap());
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    assert!(session.execute(LOOKUP, &params_for_lookup(&released)).unwrap_err().to_string().contains("Conflicting"));
    assert_eq!(history_state(&session), before_history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.snapshot().unwrap().lifecycle().disposition(&draft.target), Some(Disposition::Draft));
    // Undo steps back to pre-adoption in one step, proving no refused edit entered history.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), pre_adopt);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Build the three exact address fields that the read-only source command accepts.
fn params_for_lookup(assertion: &Assertion) -> Value {
    json!({"library":assertion.address.library,"assertion":assertion.address.id,"assertion_revision":assertion.address.revision})
}

/// A read-only session runs both lifecycle reads through each dispatch path, while adoption is
/// refused before validation. The project, revision and history stay exactly as opened.
#[test]
fn read_only_sessions_read_lifecycle_state_without_changing_project_or_history() {
    use crate::{SessionScope, error_codes::ErrorCode};
    let (mut editor, documents, draft, released) = placed();
    editor.apply(ADOPT, &params(&editor, &draft)).unwrap();
    let project = editor.snapshot().unwrap();
    let saved = encode_documents(project.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    reader.install_library_source("fixture", Arc::new(crate::library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    let before = reader.inspect();
    let (revision, root) = (reader.revision(), reader.history_root_revision());
    let lookup = reader.execute(LOOKUP, &params_for_lookup(&released)).unwrap();
    assert_eq!(lookup, json!({"assertion":released,"digest":released.digest().unwrap()}));
    let inspected = reader.execute(INSPECT, &json!({})).unwrap();
    assert_eq!(inspected["revision"], revision);
    assert_eq!(inspected["assessments"], json!([{"assertion":draft,"disposition":"draft"}]));
    assert_eq!(reader.apply(LOOKUP, &params_for_lookup(&released)).unwrap(), revision);
    assert_eq!(reader.apply(INSPECT, &json!({})).unwrap(), revision);
    for request in [params(&reader, &released), json!({"unexpected":true})] {
        for refused in [reader.execute(ADOPT, &request).unwrap_err(), reader.apply(ADOPT, &request).unwrap_err()] {
            assert_eq!(refused.code(), ErrorCode::OutOfScope);
            assert_eq!(refused.details(), json!({"command":ADOPT,"scope":"read_only"}));
        }
    }
    assert_eq!(reader.inspect(), before);
    assert_eq!((reader.revision(), reader.history_root_revision()), (revision, root));
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(reader.snapshot().unwrap().lifecycle().disposition(&draft.target), Some(Disposition::Draft));
}

/// An unknown scheme remains unknown, and a supplied policy changes classification only for its exact scheme revision.
#[test]
fn custom_and_unknown_schemes_are_not_evaluated_by_label() {
    let (mut session, mut documents, mut draft, _) = placed();
    draft.address.revision = 3;
    draft.scheme.library = "lifecycle-demo".into();
    draft.scheme.revision = 2;
    documents.insert("lifecycle-assertions/custom.json".into(), draft.encode().unwrap());
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    assert!(session.execute(ADOPT, &params(&session, &draft)).unwrap()["disposition_after"].is_null());
    let mut edit = params(&session, &draft);
    let mut policy = Policy {
        scheme: draft.scheme.clone(),
        states: vec![State { id: "draft".into(), label: "Production".into(), disposition: Disposition::Deprecated, on_place: OnPlace::Allow }],
    };
    let before_refusal = encode_documents(session.snapshot().unwrap()).unwrap();
    let before_history = history_state(&session);
    policy.scheme.revision = 1;
    edit["policy"] = json!(policy);
    assert!(session.execute(ADOPT, &edit).unwrap_err().to_string().contains("exact scheme revision"));
    assert_eq!(history_state(&session), before_history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_refusal);
    policy.scheme.revision = 2;
    edit["policy"] = json!(policy);
    assert_eq!(session.execute(ADOPT, &edit).unwrap()["disposition_after"], "deprecated");
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_refusal);
    assert_eq!(session.snapshot().unwrap().lifecycle().disposition(&draft.target), None);
}

/// Refuse invalid publisher documents and policy duplicates instead of interpreting malformed metadata.
#[test]
fn codecs_refuse_wrong_versions_unknown_fields_and_limits() {
    let (_, mut draft, _) = source();
    draft.reason = "é".repeat(MAX_NOTE_CHARS);
    draft.provenance.publisher = "é".repeat(MAX_LABEL_CHARS);
    let encoded = draft.encode().unwrap();
    assert_eq!(Assertion::read(&encoded).unwrap(), draft);
    for bad_reason in [
        "",
        " ",
        " Drawing review",
        "Drawing review ",
        "\u{feff}A",
        "A\u{feff}",
        "Drawing\nreview",
        "Drawing\treview",
        "A\0B",
        &"é".repeat(MAX_NOTE_CHARS + 1),
    ] {
        let mut invalid = draft.clone();
        invalid.reason = bad_reason.into();
        assert!(invalid.encode().is_err(), "reason {bad_reason:?}");
    }
    for bad_publisher in ["", " ", " Publisher", "Publisher ", "\u{feff}A", "A\u{feff}", "Pub\nlisher", "A\x7fB", &"é".repeat(MAX_LABEL_CHARS + 1)] {
        let mut invalid = draft.clone();
        invalid.provenance.publisher = bad_publisher.into();
        assert!(invalid.encode().is_err(), "publisher {bad_publisher:?}");
    }
    let mut value: Value = serde_json::from_str(&encoded).unwrap();
    value["target"]["unexpected"] = json!(true);
    assert!(Assertion::read(&value.to_string()).unwrap_err().contains("unknown field `unexpected`"));
    value = serde_json::from_str(&encoded).unwrap();
    value["format"] = json!("pcbcraft-lifecycle-assertion/2");
    assert!(Assertion::read(&value.to_string()).unwrap_err().contains("Unsupported lifecycle assertion format"));
    let mut policy = Policy::standard();
    policy.states = (0..MAX_STATES)
        .map(|i| State { id: format!("state-{i}"), label: "é".repeat(MAX_LABEL_CHARS), disposition: Disposition::Draft, on_place: OnPlace::Allow })
        .collect();
    assert!(policy.validate().is_ok());
    for bad_label in
        ["", " ", " Released", "Released ", "\u{feff}A", "A\u{feff}", "Re\nleased", "Released\n", "A\x7fB", &"é".repeat(MAX_LABEL_CHARS + 1)]
    {
        let mut invalid = Policy::standard();
        invalid.states[0].label = bad_label.into();
        assert!(invalid.validate().is_err(), "label {bad_label:?}");
    }
    let mut invalid = Policy::standard();
    invalid.states[0].id = "draft\n".into();
    assert!(invalid.validate().is_err());
    policy.states.push(State { id: "extra".into(), label: "Extra".into(), disposition: Disposition::Draft, on_place: OnPlace::Allow });
    assert!(policy.validate().unwrap_err().contains("must contain 1 to 64 states"));
    policy.states.truncate(2);
    policy.states[1].id = policy.states[0].id.clone();
    assert!(policy.validate().unwrap_err().contains("Duplicate lifecycle state ID"));
}

/// The lifecycle document is optional under the current header, which it never changes; older
/// headers refuse it, and an invalid document is refused.
#[test]
fn lifecycle_file_is_optional_under_the_current_header_and_refused_under_older_ones() {
    let (mut session, _, draft, _) = placed();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&before["project.json"]).unwrap()["format"], CURRENT);
    session.apply(ADOPT, &params(&session, &draft)).unwrap();
    let after = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&after["project.json"]).unwrap()["format"], CURRENT);
    let mut missing = after.clone();
    missing.remove("library/lifecycle.json");
    assert!(decode_documents(&missing).unwrap().lifecycle().is_empty());
    let orphan = edit_project_header(&after, |header| header["format"] = json!("pcbcraft-project/56"));
    assert!(decode_documents(&orphan).unwrap_err().contains(REFUSAL));
    let mut empty = after.clone();
    empty.insert("library/lifecycle.json".into(), br#"{"assertions":[],"policies":[]}"#.to_vec());
    assert!(decode_documents(&empty).unwrap_err().contains("assessment or policy count"));
    let overlay = edit_project_header(&after, |header| header["content_format"] = json!("pcbcraft-project/16"));
    assert!(decode_documents(&overlay).unwrap_err().contains("unknown field `content_format`"));
    // Unshipped numbers are not board-folder formats, so the board-folder registry refuses
    // this project's layout_root before the envelope check names the format.
    for unshipped in ["pcbcraft-project/58", "pcbcraft-project/64"] {
        let header = edit_project_header(&before, |header| header["format"] = json!(unshipped));
        let error = decode_documents(&header).unwrap_err();
        assert!(error.contains("layout_root requires a supported board-folder project format"), "{unshipped}: {error}");
    }
    // Clearing the last adopted assessment from a reopened project restores the exact prior bytes.
    let mut cleared = (*decode_documents(&after).unwrap()).clone();
    cleared.lifecycle = Arc::default();
    assert_eq!(encode_documents(Arc::new(cleared)).unwrap(), before);
}

/// The one project header the writer produces; lifecycle assessments never select another.
const CURRENT: &str = crate::persistence::CURRENT_PROJECT_FORMAT;

/// The reader's refusal of a lifecycle document under any other project header.
const REFUSAL: &str = "library/lifecycle.json requires pcbcraft-project/68";

/// Edit only the project entry point, keeping the exact other documents.
fn edit_project_header(documents: &crate::persistence::Documents, edit: impl FnOnce(&mut Value)) -> crate::persistence::Documents {
    use crate::persistence::ENTRY_POINT;
    let mut project: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    edit(&mut project);
    let mut changed = documents.clone();
    changed.insert(ENTRY_POINT.into(), serde_json::to_vec(&project).unwrap());
    changed
}

/// Encode a project lifecycle document from exact records, bypassing the adopting checks.
fn stored(assertions: &[&Assertion], policies: &[&Policy]) -> Vec<u8> {
    serde_json::to_vec(&json!({"assertions":assertions,"policies":policies})).unwrap()
}

/// A persisted document cannot pin two contents at one address, two assertions for one target,
/// or a duplicated or unused policy; the legacy single-file encoder refuses to drop assessments.
#[test]
fn assessment_documents_refuse_duplicates_orphans_and_lossy_legacy_encoding() {
    let (_, draft, released) = source();
    let standard = Policy::standard();
    assert!(Assessments::decode(&stored(&[&draft], &[&standard])).unwrap().disposition(&draft.target) == Some(Disposition::Draft));
    let mut other_target = draft.clone();
    other_target.target.id = "other-symbol".into();
    let mut custom = standard.clone();
    custom.scheme.library = "lifecycle-demo".into();
    for (bytes, message) in [
        (stored(&[&draft, &other_target], &[]), "Duplicate lifecycle assertion address or target"),
        (stored(&[&draft, &released], &[]), "Duplicate lifecycle assertion address or target"),
        (stored(&[&draft], &[&standard, &standard]), "duplicated or has no pinned assertion"),
        (stored(&[&draft], &[&custom]), "duplicated or has no pinned assertion"),
    ] {
        assert!(Assessments::decode(&bytes).unwrap_err().contains(message), "{message}");
    }
    let mut blank = Session::default();
    blank.apply("project.new", &json!({})).unwrap();
    let mut project = crate::persistence::diagnostic_snapshot(blank.snapshot().unwrap());
    crate::persistence::encode(project.clone()).unwrap();
    Arc::make_mut(&mut project).lifecycle = Arc::new(Assessments::decode(&stored(&[&draft], &[&standard])).unwrap());
    assert!(crate::persistence::encode(project).unwrap_err().contains("Lifecycle assessments require split documents"));
}

/// Source loading diagnoses an assertion published under another library instead of indexing it.
#[test]
fn source_refuses_an_assertion_from_another_library() {
    let (mut documents, mut draft, _) = source();
    draft.address.library = "other-library".into();
    draft.target.library = "other-library".into();
    documents.insert("lifecycle-assertions/foreign.json".into(), draft.encode().unwrap());
    let loaded = crate::library::sources::NativeSource::load(&documents).unwrap();
    assert!(
        loaded
            .problems()
            .iter()
            .any(|problem| problem.starts_with("lifecycle-assertions/foreign.json") && problem.contains("does not match library.json")),
        "{:?}",
        loaded.problems()
    );
}

/// A reopened project keeps its pin; a source with different content at that address cannot replace it.
#[test]
fn reopened_pin_refuses_different_content_at_the_same_address() {
    let (mut session, mut documents, draft, _) = placed();
    session.apply(ADOPT, &params(&session, &draft)).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut changed = draft.clone();
    changed.state = "obsolete".into();
    documents.insert("lifecycle-assertions/drawing-assessment.r1.json".into(), changed.encode().unwrap());
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    reopened.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    let before_history = history_state(&reopened);
    let error = reopened.execute(ADOPT, &params(&reopened, &changed)).unwrap_err().to_string();
    assert!(error.contains("already has different pinned content"), "{error}");
    assert_eq!(history_state(&reopened), before_history);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(reopened.snapshot().unwrap().lifecycle().disposition(&draft.target), Some(Disposition::Draft));
}

/// Lock the only placed part instance through the shared field command, keeping its visible fields.
fn lock_first(session: &mut Session) {
    let project = session.project().unwrap();
    let symbol = project.symbols()[0].id();
    let part = project.components().next().unwrap();
    let params = json!({"symbol":symbol,"reference":part.reference,"value":part.value,"designator_locked":true,
        "expected_revision":session.revision()});
    session.apply(crate::SET_SYMBOL_FIELDS, &params).unwrap();
}

/// A designator lock and an adopted assessment share the current header in both storage homes;
/// the historical lock header /51 refuses the lifecycle document, and Undo restores the lock-only bytes.
#[test]
fn designator_lock_and_assessment_share_the_current_header_and_refuse_historical_51() {
    for board in [false, true] {
        let (documents, draft, _) = source();
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        let key = &draft.target;
        let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
        let place = json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
            "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":0,"y_nm":0});
        session.apply(PLACE_SYMBOL, &place).unwrap();
        lock_first(&mut session);
        let locked = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&locked[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], CURRENT);
        assert!(entry.get("layout_root").is_some());
        assert!(!locked.contains_key("library/lifecycle.json"));
        session.apply(ADOPT, &params(&session, &draft)).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&saved[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], CURRENT);
        assert_eq!(entry.get("schematic_instances").is_some(), !board);
        assert!(saved.contains_key("library/lifecycle.json"));
        let reopened = decode_documents(&saved).unwrap();
        assert!(reopened.components().next().unwrap().designator_locked());
        assert_eq!(reopened.lifecycle(), session.snapshot().unwrap().lifecycle());
        assert!(!reopened.lifecycle().is_empty());
        assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
        let packed = crate::persistence::encode_packed(reopened).unwrap();
        assert_eq!(crate::persistence::decode_packed(&packed).unwrap().documents, saved);
        if let Some(path) = session.project().unwrap().instances_document_path() {
            assert_eq!(saved[&path], locked[&path]);
        }

        // Project/51 cannot carry the lifecycle document.
        let lifecycle_51 = edit_project_header(&saved, |header| header["format"] = json!("pcbcraft-project/51"));
        assert!(decode_documents(&lifecycle_51).unwrap_err().contains(REFUSAL));

        // Undoing the adoption restores the exact lock-only bytes.
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), locked);
    }
}

/// A starter symbol whose only pin offers one alternate function (a version-5 definition).
fn alternate_symbol() -> Arc<Item> {
    use crate::authoring::{Action, Primitive};
    use crate::schematic::{AlternatePinFunction, ElectricalType};
    let item = Item::new(DraftKind::Symbol).unwrap();
    let mut pin = item.objects[&1].clone();
    let Primitive::Pin { name, electrical_type, alternates, .. } = &mut pin else { panic!("expected starter pin") };
    *name = Some("GPIO".into());
    *electrical_type = ElectricalType::Bidirectional;
    *alternates = vec![AlternatePinFunction { name: "ADC_IN".into(), electrical_type: ElectricalType::Input }];
    let mut editor = crate::authoring::Session::new(item, false).unwrap();
    editor.execute(0, Action::Replace { object: 1, primitive: pin }).unwrap();
    editor.snapshot()
}

/// An adopted assessment and a chosen alternate pin function share the current header; both
/// reopen intact and re-save byte-identically. Other headers refuse the lifecycle document.
#[test]
fn assessment_with_pin_function_keeps_the_current_header() {
    use crate::persistence::ENTRY_POINT;
    for board in [false, true] {
        let (documents, draft, _) = source_for(alternate_symbol());
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        let key = &draft.target;
        let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
        let place = json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
            "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":0,"y_nm":0});
        session.apply(PLACE_SYMBOL, &place).unwrap();
        let target = json!({"part":session.project().unwrap().symbols()[0].component_id(),"terminal":"1"});
        let choice = json!({"target":target,"function":"ADC_IN","expected_revision":session.revision()});
        session.apply(crate::pin_functions::SET, &choice).unwrap();
        let chosen = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&chosen[ENTRY_POINT]).unwrap()["format"], CURRENT);
        session.apply(ADOPT, &params(&session, &draft)).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], CURRENT);
        assert_eq!(entry["components"][0]["pin_functions"], json!([{"terminal":"1","function":"ADC_IN"}]));
        assert!(saved.contains_key("library/lifecycle.json"));
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(reopened.lifecycle(), session.snapshot().unwrap().lifecycle());
        assert_eq!(reopened.lifecycle().disposition(&draft.target), Some(Disposition::Draft));
        assert_eq!(reopened.pin_function(reopened.components().next().unwrap(), "1"), Some("ADC_IN"));
        assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
        let packed = crate::persistence::encode_packed(reopened).unwrap();
        assert_eq!(crate::persistence::decode_packed(&packed).unwrap().documents, saved);
        for other in ["pcbcraft-project/48", "pcbcraft-project/52", "pcbcraft-project/58", "pcbcraft-project/64"] {
            let header = edit_project_header(&saved, |header| header["format"] = json!(other));
            let error = decode_documents(&header).unwrap_err();
            assert!(error.contains(REFUSAL), "{error}");
        }
        // Undoing the adoption returns to the exact pin-function-only bytes.
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), chosen);
    }
}

/// A project with a chosen alternate pin function and an active designator lock that adopts a
/// lifecycle assessment keeps the current header with all three records and reopens intact.
/// The lock and pin-function bytes reopen and re-save unchanged, and Undo restores them exactly.
#[test]
fn pin_function_and_lock_with_assessment_keep_the_current_header() {
    use crate::persistence::ENTRY_POINT;
    for board in [false, true] {
        let (documents, draft, _) = source_for(alternate_symbol());
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        let key = &draft.target;
        let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
        let place = json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
            "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":0,"y_nm":0});
        session.apply(PLACE_SYMBOL, &place).unwrap();
        let target = json!({"part":session.project().unwrap().symbols()[0].component_id(),"terminal":"1"});
        let choice = json!({"target":target,"function":"ADC_IN","expected_revision":session.revision()});
        session.apply(crate::pin_functions::SET, &choice).unwrap();
        lock_first(&mut session);
        let locked = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&locked[ENTRY_POINT]).unwrap()["format"], CURRENT);
        assert!(!locked.contains_key("library/lifecycle.json"));
        assert_eq!(encode_documents(decode_documents(&locked).unwrap()).unwrap(), locked);

        session.apply(ADOPT, &params(&session, &draft)).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], CURRENT);
        assert_eq!(entry["components"][0]["pin_functions"], json!([{"terminal":"1","function":"ADC_IN"}]));
        assert_eq!(entry["components"][0]["designator_locked"], json!(true));
        assert!(saved.contains_key("library/lifecycle.json"));
        let reopened = decode_documents(&saved).unwrap();
        let part = reopened.components().next().unwrap();
        assert!(part.designator_locked());
        assert_eq!(reopened.pin_function(part, "1"), Some("ADC_IN"));
        assert_eq!(reopened.lifecycle(), session.snapshot().unwrap().lifecycle());
        assert_eq!(reopened.lifecycle().disposition(&draft.target), Some(Disposition::Draft));
        assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
        let packed = crate::persistence::encode_packed(reopened).unwrap();
        assert_eq!(crate::persistence::decode_packed(&packed).unwrap().documents, saved);

        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), locked);
    }
}

/// Ordinary edits and adopting an assessment keep the current header; adopting writes only the
/// lifecycle document beside unchanged ones, and removing the last assessment restores the exact bytes.
#[test]
fn ordinary_edit_and_assessment_keep_the_current_header_and_removing_it_restores_bytes() {
    for board in [false, true] {
        let (documents, draft, _) = source();
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":board})).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        let key = &draft.target;
        let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
        let place = json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
            "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":0,"y_nm":0});
        session.apply(PLACE_SYMBOL, &place).unwrap();
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let before_entry: Value = serde_json::from_slice(&before[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(before_entry["format"], CURRENT);
        assert!(!before.contains_key("library/lifecycle.json"));

        // An ordinary edit that rewrites project.json keeps the header and round-trips cleanly.
        let symbol_id = session.project().unwrap().symbols()[0].id();
        let edit = json!({"symbol":symbol_id,"reference":"U1","value":"REV-A","expected_revision":session.revision()});
        session.apply(crate::SET_SYMBOL_FIELDS, &edit).unwrap();
        let edited = encode_documents(session.snapshot().unwrap()).unwrap();
        let edited_entry: Value = serde_json::from_slice(&edited[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(edited_entry["format"], CURRENT);
        assert!(!edited.contains_key("library/lifecycle.json"));
        assert_eq!(encode_documents(decode_documents(&edited).unwrap()).unwrap(), edited);

        // Adopting an assessment keeps the header and writes library/lifecycle.json.
        session.apply(ADOPT, &params(&session, &draft)).unwrap();
        let adopted = encode_documents(session.snapshot().unwrap()).unwrap();
        let adopted_entry: Value = serde_json::from_slice(&adopted[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(adopted_entry["format"], CURRENT);
        assert!(adopted.contains_key("library/lifecycle.json"));
        for (path, bytes) in &edited {
            if path != crate::persistence::ENTRY_POINT {
                assert_eq!(&adopted[path], bytes, "unrelated document {path}");
            }
        }

        // Removing the last assessment (via Undo or on a reopened snapshot) restores the exact bytes.
        let mut cleared = (*decode_documents(&adopted).unwrap()).clone();
        cleared.lifecycle = Arc::default();
        assert_eq!(encode_documents(Arc::new(cleared)).unwrap(), edited);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), edited);
    }
}

/// Positional JSON arrays are refused at every level of assertion files, lifecycle.json and MCP policies.
#[test]
fn positional_json_arrays_are_refused_in_assertions_assessments_and_policy() {
    let (mut session, _, draft, _) = placed();
    let standard = Policy::standard();
    let base: Value = serde_json::from_str(&draft.encode().unwrap()).unwrap();
    let positional_assertion =
        json!([FORMAT, &base["address"], &base["target"], &base["scheme"], &base["state"], &base["reason"], &base["provenance"]]);
    assert!(Assertion::read(&positional_assertion.to_string()).unwrap_err().contains("expected an object"));
    for (field, array) in [
        ("address", json!([draft.address.library, draft.address.id, draft.address.revision])),
        ("target", json!([draft.target.library, "symbol", draft.target.id, draft.target.revision])),
        ("scheme", json!([draft.scheme.library, draft.scheme.id, draft.scheme.revision])),
        ("provenance", json!([draft.provenance.publisher])),
    ] {
        let mut mutated = base.clone();
        mutated[field] = array;
        assert!(Assertion::read(&mutated.to_string()).unwrap_err().contains("expected an object"), "nested {field}");
    }

    let positional_stored = json!([[&base], [&standard]]);
    let positional_assertion_item = json!({"assertions":[&positional_assertion],"policies":[]});
    let positional_policy_item = json!({
        "assertions":[&base],
        "policies":[[&standard.scheme, [["draft", "Draft", "draft"]]]]
    });
    for (label, value) in [("stored", positional_stored), ("assertion item", positional_assertion_item), ("policy item", positional_policy_item)] {
        let bytes = serde_json::to_vec(&value).unwrap();
        assert!(Assessments::decode(&bytes).unwrap_err().contains("expected an object"), "{label}");
    }

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let before_history = history_state(&session);
    for (label, policy) in [
        ("policy", json!([&standard.scheme, [{"id":"draft","label":"Draft","disposition":"draft"}]])),
        (
            "policy.scheme",
            json!({"scheme":[&standard.scheme.library, &standard.scheme.id, standard.scheme.revision],"states":[{"id":"draft","label":"Draft","disposition":"draft"}]}),
        ),
        ("policy.states[0]", json!({"scheme":&standard.scheme,"states":[["draft","Draft","draft"]]})),
    ] {
        let mut request = params(&session, &draft);
        request["policy"] = policy;
        assert!(session.execute(ADOPT, &request).is_err(), "{label}");
        assert_eq!(history_state(&session), before_history, "{label}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before, "{label}");
    }
}

/// Build a native source with `count` distinct symbols and assertions (each on its own scheme revision).
fn bulk_source(count: usize, reason: &str) -> (Documents, Vec<Assertion>) {
    let (base_docs, template, _) = source();
    let symbol_path = base_docs.keys().find(|path| path.starts_with("symbols/")).unwrap().clone();
    let symbol_value: Value = serde_json::from_str(&base_docs[&symbol_path]).unwrap();
    let mut documents = Documents::new();
    documents.insert("library.json".into(), base_docs["library.json"].clone());
    let mut assertions = Vec::with_capacity(count);
    for index in 0..count {
        let id = format!("sym-{index}");
        let mut sym = symbol_value.clone();
        sym["id"] = json!(id);
        documents.insert(format!("symbols/{id}.json"), sym.to_string());
        let mut assertion = template.clone();
        assertion.address.id = format!("assess-{index}");
        assertion.address.revision = 1;
        assertion.target.id = id;
        assertion.scheme = Reference { library: "lifecycle-demo".into(), id: "scheme".into(), revision: (index + 1) as u32 };
        assertion.reason = reason.into();
        documents.insert(format!("lifecycle-assertions/assess-{index}.r1.json"), assertion.encode().unwrap());
        assertions.push(assertion);
    }
    (documents, assertions)
}

/// Boundary tests for 128/129 assessments, 32/33 policies, and the 4 MiB document size limit,
/// including dry-run parity and unchanged revision/history/bytes on every refusal.
#[test]
fn assessment_and_policy_count_and_size_limits_refuse_cleanly() {
    // 1. 128 assessments accepted, 129th refused (apply and dry_run).
    let (documents, assertions) = bulk_source(129, "Pending review");
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    for assertion in &assertions[..128] {
        session.execute(ADOPT, &params(&session, assertion)).unwrap();
    }
    let at_limit = encode_documents(session.snapshot().unwrap()).unwrap();
    let at_limit_history = history_state(&session);
    for dry_run in [true, false] {
        let mut over = params(&session, &assertions[128]);
        over["dry_run"] = json!(dry_run);
        assert!(session.execute(ADOPT, &over).unwrap_err().to_string().contains("up to 128 lifecycle assessments"));
        assert_eq!(history_state(&session), at_limit_history);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), at_limit);
    }

    // 2. 32 policies accepted, 33rd refused (apply and dry_run).
    let (policy_docs, policy_assertions) = bulk_source(33, "Policy check");
    let mut policy_session = Session::default();
    policy_session.apply("project.new", &json!({})).unwrap();
    policy_session.execute(LOAD, &json!({"source":"fixture","documents":policy_docs})).unwrap();
    for assertion in &policy_assertions[..32] {
        let mut req = params(&policy_session, assertion);
        req["policy"] = json!(Policy {
            scheme: assertion.scheme.clone(),
            states: vec![State { id: "draft".into(), label: "Draft".into(), disposition: Disposition::Draft, on_place: OnPlace::Allow }],
        });
        policy_session.execute(ADOPT, &req).unwrap();
    }
    let at_policy_limit = encode_documents(policy_session.snapshot().unwrap()).unwrap();
    let at_policy_history = history_state(&policy_session);
    for dry_run in [true, false] {
        let mut over = params(&policy_session, &policy_assertions[32]);
        over["dry_run"] = json!(dry_run);
        over["policy"] = json!(Policy {
            scheme: policy_assertions[32].scheme.clone(),
            states: vec![State { id: "draft".into(), label: "Draft".into(), disposition: Disposition::Draft, on_place: OnPlace::Allow }],
        });
        assert!(policy_session.execute(ADOPT, &over).unwrap_err().to_string().contains("up to 32 lifecycle policies"));
        assert_eq!(history_state(&policy_session), at_policy_history);
        assert_eq!(encode_documents(policy_session.snapshot().unwrap()).unwrap(), at_policy_limit);
    }

    // 3. Exact 4 MiB accepted vs 4 MiB + 1 refused in decode, and ADOPT exceeding 4 MiB refused cleanly.
    const FOUR_MIB: usize = 4 * 1024 * 1024;
    let (_, draft, _) = source();
    let standard = Policy::standard();
    let mut padded = stored(&[&draft], &[&standard]);
    padded.resize(FOUR_MIB, b' ');
    assert!(Assessments::decode(&padded).is_ok());
    padded.push(b' ');
    assert!(Assessments::decode(&padded).unwrap_err().contains("exceeds 4 MiB"));

    // 128 max-character 4-byte UTF-8 assertions (~2.1 MiB) + 32 max-state policies (~2.1 MiB) cross 4 MiB.
    let big_reason = "😀".repeat(MAX_NOTE_CHARS);
    let big_label = "😀".repeat(MAX_LABEL_CHARS);
    let (big_docs, big_assertions) = bulk_source(128, &big_reason);
    let mut size_session = Session::default();
    size_session.apply("project.new", &json!({})).unwrap();
    size_session.execute(LOAD, &json!({"source":"fixture","documents":big_docs})).unwrap();
    let mut hit_size_limit = false;
    for (index, assertion) in big_assertions.iter().enumerate() {
        let mut req = params(&size_session, assertion);
        if index < 32 {
            let states = (0..MAX_STATES)
                .map(|i| State {
                    id: if i == 0 { "draft".into() } else { format!("s-{i}") },
                    label: big_label.clone(),
                    disposition: Disposition::Draft,
                    on_place: OnPlace::Allow,
                })
                .collect();
            req["policy"] = json!(Policy { scheme: assertion.scheme.clone(), states });
        }
        let before = encode_documents(size_session.snapshot().unwrap()).unwrap();
        let before_history = history_state(&size_session);
        let mut dry = req.clone();
        dry["dry_run"] = json!(true);
        match size_session.execute(ADOPT, &dry) {
            Ok(_) => {
                assert_eq!(history_state(&size_session), before_history);
                size_session.execute(ADOPT, &req).unwrap();
            }
            Err(error) => {
                assert!(error.to_string().contains("exceeds 4 MiB"), "{error}");
                assert_eq!(history_state(&size_session), before_history);
                assert_eq!(encode_documents(size_session.snapshot().unwrap()).unwrap(), before);
                let mut job = size_session.prepare_lifecycle_adoption(req.clone()).unwrap();
                let overflow = loop {
                    match job.step() {
                        Ok(None) => continue,
                        Ok(Some(_)) => panic!("oversized adoption returned a candidate"),
                        Err(error) => break error,
                    }
                };
                assert_eq!(job.last_step_lifecycle_work(), (1, 64));
                assert!(overflow.to_string().contains("exceeds 4 MiB"));
                assert!(job.step().unwrap().is_none());
                assert_eq!(job.last_step_lifecycle_work(), (0, 0));
                assert_eq!(history_state(&size_session), before_history);
                assert!(size_session.execute(ADOPT, &req).unwrap_err().to_string().contains("exceeds 4 MiB"));
                assert_eq!(history_state(&size_session), before_history);
                assert_eq!(encode_documents(size_session.snapshot().unwrap()).unwrap(), before);
                hit_size_limit = true;
                break;
            }
        }
    }
    assert!(hit_size_limit, "expected 4 MiB lifecycle document limit refusal");
}

/// Pre-folder projects (/6 and /9) and a boardless project with a footprint choice can adopt a
/// lifecycle assessment, save under the current header and reopen cleanly.
#[test]
fn pre_folder_projects_adopt_lifecycle_and_reopen_under_the_current_header() {
    let base: crate::persistence::Documents = [
        (crate::persistence::ENTRY_POINT, include_bytes!("../../../../../app/tests/fixtures/split/two-resistors/project.json").as_slice()),
        ("board.json", include_bytes!("../../../../../app/tests/fixtures/split/two-resistors/board.json").as_slice()),
        (
            "sheets/0bbcf5e3-dd21-47b3-ae6b-bd66c8f97989.json",
            include_bytes!("../../../../../app/tests/fixtures/split/two-resistors/sheets/0bbcf5e3-dd21-47b3-ae6b-bd66c8f97989.json").as_slice(),
        ),
        (
            "library/symbols/starter/resistor.r1.json",
            include_bytes!("../../../../../app/tests/fixtures/split/two-resistors/library/symbols/starter/resistor.r1.json").as_slice(),
        ),
    ]
    .into_iter()
    .map(|(path, bytes)| (path.to_owned(), bytes.to_vec()))
    .collect();

    let project_6 = edit_project_header(&base, |header| header["format"] = json!("pcbcraft-project/6"));
    let mut project_9 = edit_project_header(&base, |header| {
        header["format"] = json!("pcbcraft-project/9");
        header["numeric_id_high_water"] = json!(4);
        header["boards"] = json!([]);
    });
    project_9.remove("board.json");

    // A boardless project/9 pins a package for component 2 (R1) as a schematic footprint choice,
    // saved under the current header. The command addresses the component, not a sheet symbol, and
    // resolves only exact catalog footprints such as basic-components/resistor-0402 r4.
    let mut prep_13 = Session::default();
    prep_13.open_snapshot(decode_documents(&project_9).unwrap());
    prep_13
        .apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": "component-2",
                "library": "basic-components",
                "definition": "resistor-0402",
                "definition_revision": 4,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": prep_13.revision(),
            }),
        )
        .unwrap();
    let project_13 = encode_documents(prep_13.snapshot().unwrap()).unwrap();
    let entry_13: Value = serde_json::from_slice(&project_13[crate::persistence::ENTRY_POINT]).unwrap();
    assert_eq!(entry_13["format"], CURRENT);
    assert_eq!(entry_13["footprint_choices"][0]["component"], 2);

    let (documents, draft, _) = source();
    for (label, fixture) in [("project/6", project_6), ("project/9", project_9), ("footprint choice", project_13)] {
        let mut session = Session::default();
        session.open_snapshot(decode_documents(&fixture).unwrap());
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        session.execute(ADOPT, &params(&session, &draft)).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&saved[crate::persistence::ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], CURRENT, "{label}");
        assert_eq!(entry.get("footprint_choices").is_some(), label == "footprint choice", "{label}");
        assert!(saved.contains_key("library/lifecycle.json"), "{label}");
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(reopened.lifecycle().disposition(&draft.target), Some(Disposition::Draft), "{label}");
        assert_eq!(encode_documents(reopened).unwrap(), saved, "{label}");
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before, "{label}");
    }
}

/// Retaining assertion history per registration ensures that a refresh omitting a revision cannot
/// erase its previously seen content: re-introducing the same content succeeds, re-introducing
/// mutated content quarantines the address, and explicit removal clears the history.
#[test]
fn refresh_omitting_assertion_retains_history_and_quarantines_mutated_reintroduction() {
    let (documents, draft, released) = source();
    let mut omitted = documents.clone();
    assert!(omitted.remove("lifecycle-assertions/drawing-assessment.r1.json").is_some());

    let mut mutated_assertion = draft.clone();
    mutated_assertion.reason = "Silently altered after omission".into();
    let mut mutated = documents.clone();
    mutated.insert("lifecycle-assertions/drawing-assessment.r1.json".into(), mutated_assertion.encode().unwrap());

    let mut catalog = Catalog::default();
    catalog.install("fixture", Arc::new(NativeSource::load(&documents).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap().as_ref(), &draft);
    assert_eq!(catalog.lifecycle_assertion(&released.address).unwrap().as_ref(), &released);

    // Refresh omitting r1 hides r1 while retaining its seen history for future refreshes.
    catalog.install("fixture", Arc::new(NativeSource::load(&omitted).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap_err(), "Lifecycle assertion revision is unavailable");
    assert_eq!(catalog.lifecycle_assertion(&released.address).unwrap().as_ref(), &released);

    // Re-introducing identical content for r1 restores availability without false conflict.
    catalog.install("fixture", Arc::new(NativeSource::load(&documents).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap().as_ref(), &draft);

    // Omitting r1 and then re-introducing mutated content quarantines the address.
    catalog.install("fixture", Arc::new(NativeSource::load(&omitted).unwrap())).unwrap();
    catalog.install("fixture", Arc::new(NativeSource::load(&mutated).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap_err(), "Conflicting content at this immutable lifecycle assertion address");
    assert_eq!(catalog.lifecycle_assertion(&released.address).unwrap().as_ref(), &released);

    // Explicit removal clears retained assertion history for the registration.
    catalog.remove("fixture").unwrap();
    catalog.install("fixture", Arc::new(NativeSource::load(&mutated).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap().as_ref(), &mutated_assertion);
}

/// Omission hides an assertion without letting another registration reuse its immutable address.
#[test]
fn omitted_assertion_history_checks_content_across_registrations() {
    let (documents, draft, released) = source();
    let path = "lifecycle-assertions/drawing-assessment.r1.json";
    let mut omitted = documents.clone();
    assert!(omitted.remove(path).is_some());
    let mut changed = draft.clone();
    changed.reason = "Changed reason in another registration".into();
    let mut changed_documents = documents.clone();
    changed_documents.insert(path.into(), changed.encode().unwrap());
    let original = Arc::new(NativeSource::load(&documents).unwrap());

    let mut catalog = Catalog::default();
    catalog.install("first", original.clone()).unwrap();
    catalog.install("first", Arc::new(NativeSource::load(&omitted).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap_err(), "Lifecycle assertion revision is unavailable");

    catalog.install("second", original).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap().as_ref(), &draft);
    catalog.remove("second").unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap_err(), "Lifecycle assertion revision is unavailable");

    catalog.install("second", Arc::new(NativeSource::load(&changed_documents).unwrap())).unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap_err(), "Conflicting content at this immutable lifecycle assertion address");
    assert_eq!(catalog.lifecycle_assertion(&released.address).unwrap().as_ref(), &released);

    catalog.remove("first").unwrap();
    assert_eq!(catalog.lifecycle_assertion(&draft.address).unwrap().as_ref(), &changed);
}

/// The standard scheme with `on_place: warn` for the obsolete state only.
fn warn_on_obsolete() -> Policy {
    let mut policy = Policy::standard();
    policy.states.iter_mut().filter(|state| state.id != "obsolete").for_each(|state| state.on_place = OnPlace::Allow);
    policy
}

/// Load the fixture with an obsolete assertion about its symbol and adopt it, with an optional
/// policy, before anything is placed.
fn adopted_obsolete(policy: Option<Policy>) -> (Session, Assertion) {
    adopted_state("obsolete", policy)
}

/// Build a standard lifecycle policy with every state explicitly set to `OnPlace::Allow`.
fn allow_all() -> Policy {
    let mut policy = Policy::standard();
    for state in &mut policy.states {
        state.on_place = OnPlace::Allow;
    }
    policy
}

/// Load a fresh project and adopt one symbol assertion in `state`, optionally supplying an
/// explicit `policy` instead of relying on the default standard mapping.
fn adopted_state(state: &str, policy: Option<Policy>) -> (Session, Assertion) {
    let (mut documents, draft, _) = source();
    let mut obsolete = draft;
    obsolete.address.revision = 3;
    obsolete.state = state.into();
    obsolete.reason = "Drawing review".into();
    documents.insert("lifecycle-assertions/drawing-assessment.r3.json".into(), obsolete.encode().unwrap());
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    let mut adopt = params(&session, &obsolete);
    if let Some(policy) = policy {
        adopt["policy"] = json!(policy);
    }
    session.execute(ADOPT, &adopt).unwrap();
    (session, obsolete)
}

/// Place the exact symbol revision through the shared command and return the reply.
fn place(session: &mut Session, key: &Key, x_nm: i64) -> Value {
    let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
    let request = json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
        "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":x_nm,"y_nm":0});
    session.execute(PLACE_SYMBOL, &request).unwrap()
}

/// Verify all four standard lifecycle states complete placement with the expected findings
/// (`none` / `info` / `warning` / `warning`) and preserve identical results after offline reopen.
#[test]
fn standard_lifecycle_placement_and_offline_inspection() {
    for (state, severity) in [("released", None), ("draft", Some("info")), ("deprecated", Some("warning")), ("obsolete", Some("warning"))] {
        let (mut session, assertion) = adopted_state(state, None);
        let before = session.revision();
        let reply = place(&mut session, &assertion.target, 0);
        assert_eq!(session.revision(), before + 1);
        let project = session.snapshot().unwrap();
        assert_eq!(project.components().count(), 1);
        let listed = session.execute(FINDINGS, &json!({})).unwrap()["findings"].clone();
        assert_eq!(listed.as_array().unwrap().len(), usize::from(severity.is_some()));
        if let Some(level) = severity {
            assert_eq!(listed[0]["severity"], level);
            assert_eq!(listed[0]["state"], state);
        }
        if severity == Some("warning") {
            assert_eq!(reply["findings"], listed);
        } else {
            assert!(reply.get("findings").is_none());
        }
        let mut offline = Session::default();
        offline.open_snapshot(decode_documents(&encode_documents(project).unwrap()).unwrap());
        assert!(offline.libraries().lifecycle_assertion(&assertion.address).is_err());
        assert_eq!(offline.execute(FINDINGS, &json!({})).unwrap()["findings"], listed);
        let reopened = offline.project().unwrap();
        let inspected: Vec<_> = reopened.component_lifecycle_findings(reopened.components().next().unwrap()).collect();
        assert_eq!(json!(inspected), listed);
    }
}

/// Reopening a project saved by an earlier build whose stored `pcbcraft/lifecycle` r1 policy has
/// no `on_place` fields treats `deprecated` and `obsolete` as `warn` by default, while keeping
/// `draft` informational and `released` silent. Re-adopting without a policy keeps `warn`, and an
/// explicit `allow` override persists across reopen and suppresses warnings.
#[test]
fn reopened_legacy_standard_policy_without_on_place_warns_by_default() {
    #[derive(serde::Serialize)]
    struct LegacyState<'a> {
        id: &'a str,
        label: &'a str,
        disposition: Disposition,
    }
    #[derive(serde::Serialize)]
    struct LegacyPolicy<'a> {
        scheme: Reference,
        states: Vec<LegacyState<'a>>,
    }
    #[derive(serde::Serialize)]
    struct LegacyStored<'a> {
        assertions: Vec<&'a Assertion>,
        policies: Vec<LegacyPolicy<'a>>,
    }

    let legacy_policy = || LegacyPolicy {
        scheme: Policy::standard().scheme,
        states: vec![
            LegacyState { id: "draft", label: "Draft", disposition: Disposition::Draft },
            LegacyState { id: "released", label: "Released", disposition: Disposition::Released },
            LegacyState { id: "deprecated", label: "Deprecated", disposition: Disposition::Deprecated },
            LegacyState { id: "obsolete", label: "Obsolete", disposition: Disposition::Obsolete },
        ],
    };

    for (state, expected_on_place, expected_severity) in [
        ("released", OnPlace::Allow, None),
        ("draft", OnPlace::Allow, Some("info")),
        ("deprecated", OnPlace::Warn, Some("warning")),
        ("obsolete", OnPlace::Warn, Some("warning")),
    ] {
        let (mut documents, draft, _) = source();
        let mut assertion = draft;
        assertion.address.revision = 3;
        assertion.state = state.into();
        assertion.reason = format!("Legacy {state} assessment");
        documents.insert("lifecycle-assertions/drawing-assessment.r3.json".into(), assertion.encode().unwrap());

        // Build a project with one placed symbol and a main-shaped library/lifecycle.json that has
        // no `on_place` field anywhere in its stored standard policy.
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        place(&mut session, &assertion.target, 0);
        let mut saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut legacy_bytes = serde_json::to_vec_pretty(&LegacyStored { assertions: vec![&assertion], policies: vec![legacy_policy()] }).unwrap();
        legacy_bytes.push(b'\n');
        assert!(!std::str::from_utf8(&legacy_bytes).unwrap().contains("on_place"));
        saved.insert("library/lifecycle.json".into(), legacy_bytes.clone());

        // Reopen offline (no source loaded): findings and on_place reflect the standard defaults,
        // and re-encoding preserves the exact legacy bytes without injecting `on_place`.
        let mut offline = Session::default();
        offline.open_snapshot(decode_documents(&saved).unwrap());
        assert!(offline.libraries().lifecycle_assertion(&assertion.address).is_err());
        let project = offline.snapshot().unwrap();
        assert_eq!(project.lifecycle().on_place(&assertion.target).map(|(_, action)| action), Some(expected_on_place));
        let first_instance = project.components().next().unwrap().id();
        let offline_findings = offline.execute(FINDINGS, &json!({})).unwrap()["findings"].clone();
        assert_eq!(offline_findings.as_array().unwrap().len(), usize::from(expected_severity.is_some()), "{state}");
        if let Some(level) = expected_severity {
            assert_eq!(offline_findings[0]["instance"], first_instance);
            assert_eq!(offline_findings[0]["revision"], json!(assertion.target));
            assert_eq!(offline_findings[0]["assertion"], json!(assertion.address));
            assert_eq!(offline_findings[0]["state"], state);
            assert_eq!(offline_findings[0]["severity"], level);
        }
        let resaved = encode_documents(project).unwrap();
        assert_eq!(resaved["library/lifecycle.json"], legacy_bytes, "{state}");

        // Load the source into the reopened session: placing another copy emits an inline warning
        // for deprecated/obsolete only, and re-adopting without a policy preserves `warn`.
        offline.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        let before = offline.revision();
        let reply = place(&mut offline, &assertion.target, 20_000_000);
        assert_eq!(offline.revision(), before + 1);
        let second_instance = offline.project().unwrap().components().last().unwrap().id();
        if expected_severity == Some("warning") {
            let inline = reply["findings"].as_array().unwrap();
            assert_eq!(inline.len(), 1, "{state}");
            assert_eq!(inline[0]["instance"], second_instance);
            assert_eq!(inline[0]["revision"], json!(assertion.target));
            assert_eq!(inline[0]["assertion"], json!(assertion.address));
            assert_eq!(inline[0]["state"], state);
            assert_eq!(inline[0]["severity"], "warning");
        } else {
            assert!(reply.get("findings").is_none(), "{state}");
        }
        let both_findings = offline.execute(FINDINGS, &json!({})).unwrap()["findings"].clone();
        assert_eq!(both_findings.as_array().unwrap().len(), if expected_severity.is_some() { 2 } else { 0 }, "{state}");

        let readopt = offline.execute(ADOPT, &params(&offline, &assertion)).unwrap();
        assert_eq!(readopt["changed"], false);
        assert_eq!(offline.snapshot().unwrap().lifecycle().on_place(&assertion.target).map(|(_, action)| action), Some(expected_on_place));

        // Explicitly overriding deprecated/obsolete to `allow` persists `"on_place": "allow"`,
        // survives offline reopen, suppresses warnings, and stays `allow` across re-adoption.
        if expected_severity == Some("warning") {
            let mut allow_req = params(&offline, &assertion);
            allow_req["policy"] = json!(allow_all());
            assert_eq!(offline.execute(ADOPT, &allow_req).unwrap()["policy_changed"], true);
            assert_eq!(offline.execute(FINDINGS, &json!({})).unwrap()["findings"], json!([]));
            assert!(place(&mut offline, &assertion.target, 40_000_000).get("findings").is_none());

            let overridden = encode_documents(offline.snapshot().unwrap()).unwrap();
            let stored_doc: Value = serde_json::from_slice(&overridden["library/lifecycle.json"]).unwrap();
            let stored_state = stored_doc["policies"][0]["states"].as_array().unwrap().iter().find(|s| s["id"] == state).unwrap();
            assert_eq!(stored_state["on_place"], "allow");

            let mut reopened_allow = Session::default();
            reopened_allow.open_snapshot(decode_documents(&overridden).unwrap());
            assert_eq!(reopened_allow.snapshot().unwrap().lifecycle().on_place(&assertion.target).map(|(_, action)| action), Some(OnPlace::Allow));
            assert_eq!(reopened_allow.execute(FINDINGS, &json!({})).unwrap()["findings"], json!([]));
            reopened_allow.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
            assert!(place(&mut reopened_allow, &assertion.target, 60_000_000).get("findings").is_none());
            assert_eq!(reopened_allow.execute(ADOPT, &params(&reopened_allow, &assertion)).unwrap()["changed"], false);
            assert_eq!(reopened_allow.snapshot().unwrap().lifecycle().on_place(&assertion.target).map(|(_, action)| action), Some(OnPlace::Allow));
        }
    }
}

/// `on_place` round trips through the policy and the saved project; omitted reads as `allow` for
/// `draft`/`released` and `warn` for `deprecated`/`obsolete` (defaults are not written), and any
/// value but `allow` or `warn`, including `refuse` and `null`, is refused unchanged.
#[test]
fn policy_on_place_round_trips() {
    let standard = Policy::standard();
    let standard_value = json!(standard);
    assert_eq!(Policy::from_value(standard_value.clone()).unwrap(), standard);
    assert!(standard_value["states"].as_array().unwrap().iter().all(|state| state.get("on_place").is_none()));
    assert_eq!(standard.on_place("draft"), Some(OnPlace::Allow));
    assert_eq!(standard.on_place("released"), Some(OnPlace::Allow));
    assert_eq!(standard.on_place("deprecated"), Some(OnPlace::Warn));
    assert_eq!(standard.on_place("obsolete"), Some(OnPlace::Warn));

    let policy = warn_on_obsolete();
    let value = json!(policy);
    assert_eq!(Policy::from_value(value.clone()).unwrap(), policy);
    assert!(value["states"][0].get("on_place").is_none());
    assert!(value["states"][1].get("on_place").is_none());
    assert_eq!(value["states"][2], json!({"id":"deprecated","label":"Deprecated","disposition":"deprecated","on_place":"allow"}));
    assert_eq!(value["states"][3], json!({"id":"obsolete","label":"Obsolete","disposition":"obsolete"}));
    assert_eq!(policy.on_place("draft"), Some(OnPlace::Allow));
    assert_eq!(policy.on_place("deprecated"), Some(OnPlace::Allow));
    assert_eq!(policy.on_place("obsolete"), Some(OnPlace::Warn));
    assert_eq!(policy.on_place("unmapped"), None);

    let allowed_value = json!(allow_all());
    assert!(allowed_value["states"][0].get("on_place").is_none());
    assert!(allowed_value["states"][1].get("on_place").is_none());
    assert_eq!(allowed_value["states"][2]["on_place"], "allow");
    assert_eq!(allowed_value["states"][3]["on_place"], "allow");
    assert_eq!(Policy::from_value(allowed_value).unwrap(), allow_all());

    let (mut session, obsolete) = adopted_obsolete(Some(policy.clone()));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let lifecycle = reopened.snapshot().unwrap().lifecycle().clone();
    assert_eq!(
        lifecycle.on_place(&obsolete.target).map(|(assertion, on_place)| (assertion.clone(), on_place)),
        Some((obsolete.clone(), OnPlace::Warn))
    );
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);

    let mut explicit = json!(policy);
    explicit["states"][3]["on_place"] = json!("allow");
    assert_eq!(Policy::from_value(explicit).unwrap(), allow_all());

    let mut explicit_warn = json!(standard);
    explicit_warn["states"][0]["on_place"] = json!("warn");
    explicit_warn["states"][3]["on_place"] = json!("warn");
    let decoded_warn = Policy::from_value(explicit_warn).unwrap();
    assert_eq!(decoded_warn.on_place("draft"), Some(OnPlace::Warn));
    assert_eq!(decoded_warn.on_place("obsolete"), Some(OnPlace::Warn));
    let reencoded_warn = json!(decoded_warn);
    assert_eq!(reencoded_warn["states"][0]["on_place"], "warn");
    assert!(reencoded_warn["states"][3].get("on_place").is_none());

    let before = history_state(&session);
    let mut stored: Value = serde_json::from_slice(&saved["library/lifecycle.json"]).unwrap();
    let invalid =
        [json!("refuse"), json!("Warn"), json!("block"), json!({"allow":null}), json!({"warn":null}), Value::Null, json!(false), json!(1), json!([])];
    for refused in invalid {
        let mut value = json!(policy);
        value["states"][3]["on_place"] = refused.clone();
        let error = Policy::from_value(value.clone()).unwrap_err();
        if refused.is_string() {
            assert!(error.contains("unknown variant"), "{refused}");
        }
        stored["policies"][0] = value.clone();
        assert!(Assessments::decode(&serde_json::to_vec(&stored).unwrap()).is_err(), "{refused}");
        let mut adopt = params(&session, &obsolete);
        adopt["policy"] = value;
        assert_eq!(session.execute(ADOPT, &adopt).unwrap_err().code(), crate::error_codes::ErrorCode::InvalidParams, "{refused}");
        assert_eq!(history_state(&session), before);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    }
}

/// A prepared adoption is not authority to apply against another session, a later project,
/// or a changed publisher registration with the same project revision.
#[test]
fn prepared_lifecycle_adoption_rechecks_snapshot_and_source() {
    for target in ["other session", "reopened", "source removed"] {
        let (documents, assertion, _) = source();
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
        let snapshot = session.snapshot().unwrap();
        let mut job = session.prepare_lifecycle_adoption(params(&session, &assertion)).unwrap();
        let prepared = loop {
            if let Some(prepared) = job.step().unwrap() {
                break prepared;
            }
        };
        assert!(session.project().unwrap().lifecycle().is_empty());
        match target {
            "other session" => {
                let mut other = Session::default();
                other.open_snapshot(snapshot);
                other.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
                session = other;
            }
            "reopened" => session.open_snapshot(snapshot),
            _ => {
                let revision = session.revision();
                session.execute(crate::library::sources::REMOVE, &json!({"source":"fixture"})).unwrap();
                assert_eq!(session.revision(), revision);
            }
        }
        let before = session.snapshot().unwrap();
        let state = history_state(&session);
        assert!(session.commit_lifecycle_adoption(prepared).is_err(), "{target}");
        assert_eq!(history_state(&session), state, "{target}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{target}");
    }
}

/// With `warn` for the obsolete state, placing a part whose adopted assessment is obsolete
/// places it and reports exactly one finding naming the instance, the revision and the state.
#[test]
fn place_warns_on_approaching_eol() {
    let (mut session, obsolete) = adopted_obsolete(Some(warn_on_obsolete()));
    let before = session.revision();
    let reply = place(&mut session, &obsolete.target, 0);
    assert_eq!(session.revision(), before + 1);
    let project = session.snapshot().unwrap();
    let part = project.components().next().unwrap();
    assert_eq!(project.components().count(), 1);
    let findings = reply["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["instance"], part.id());
    assert_eq!(findings[0]["reference"], part.reference());
    assert_eq!(findings[0]["revision"], json!(obsolete.target));
    assert_eq!(findings[0]["state"], "obsolete");
    assert_eq!(findings[0]["assertion"], json!(obsolete.address));
    // A second placement reports only the part it adds.
    assert_eq!(place(&mut session, &obsolete.target, 20_000_000)["findings"].as_array().unwrap().len(), 1);
}

/// The normal edit, just below the schematic cap, checks zero or one components for lifecycle
/// advisories; only a deliberate report visits the rest. The counts exclude the edit itself.
#[test]
fn placement_advisories_do_not_visit_unrelated_components() {
    use super::placement::{ADVISORY_VISITS, COMPONENT_ITERATIONS};
    use crate::schematic::MAX_SYMBOLS;
    let (mut session, obsolete) = adopted_obsolete(Some(warn_on_obsolete()));
    session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let mut large = session.project().unwrap().clone();
    let template = large.components().next().unwrap().clone();
    let drawing = large.symbols()[0].clone();
    for index in 1..MAX_SYMBOLS - 1 {
        let ordinal = drawing.ordinal + index as u64;
        let mut part = template.clone();
        part.ordinal = ordinal;
        part.reference_number = template.reference_number + index;
        part.reference = format!("R{}", part.reference_number);
        let mut symbol = drawing.clone();
        symbol.ordinal = ordinal;
        symbol.component = ordinal;
        symbol.position.x_nm = (index % 64) as i64 * 10_160_000;
        symbol.position.y_nm = (index / 64) as i64 * 10_160_000;
        Arc::make_mut(&mut large.components).insert(ordinal, part);
        Arc::make_mut(&mut large.units).insert((ordinal, symbol.unit.clone()), ordinal);
        Arc::make_mut(&mut large.sheet_mut().symbols).push(symbol);
    }
    let symbol = session.libraries().item(&obsolete.target).unwrap().symbol().unwrap();
    let mut unassessed = large.clone();
    unassessed.lifecycle = Arc::default();
    let mut allow = large.clone();
    let (allowed, _) = adopted_obsolete(Some(allow_all()));
    allow.lifecycle = allowed.project().unwrap().lifecycle.clone();
    for (project, expected) in [(unassessed, 0), (allow, 0), (large, 1)] {
        session.open_snapshot(Arc::new(project));
        assert_eq!(session.project().unwrap().components().count(), MAX_SYMBOLS - 1);
        let mut request = json!({"library":symbol.library,"definition":symbol.id,"definition_revision":symbol.revision(),
            "definition_digest":symbol_digest(&symbol).unwrap(),"expected_revision":session.revision(),"x_nm":0,"y_nm":-20_320_000});
        ADVISORY_VISITS.with(|count| count.set(0));
        COMPONENT_ITERATIONS.with(|count| count.set(0));
        let findings = session.apply_with_placement_findings(PLACE_SYMBOL, &request).unwrap();
        assert_eq!(COMPONENT_ITERATIONS.with(std::cell::Cell::get), 0, "even an ordinal-only before/after scan is forbidden");
        assert_eq!(findings.len(), expected);
        assert_eq!(ADVISORY_VISITS.with(std::cell::Cell::get), expected);
        let snapshot = session.snapshot().unwrap();
        assert_eq!(snapshot.components().count(), MAX_SYMBOLS);
        if let [finding] = findings.as_slice() {
            assert_eq!(finding.instance, snapshot.components().last().unwrap().id());
            ADVISORY_VISITS.with(|count| count.set(0));
            COMPONENT_ITERATIONS.with(|count| count.set(0));
            assert_eq!(session.execute(FINDINGS, &json!({})).unwrap()["findings"], json!(findings));
            assert_eq!(ADVISORY_VISITS.with(std::cell::Cell::get), MAX_SYMBOLS);
            assert_eq!(COMPONENT_ITERATIONS.with(std::cell::Cell::get), MAX_SYMBOLS);
        }
        let history = history_state(&session);
        request["expected_revision"] = json!(session.revision());
        ADVISORY_VISITS.with(|count| count.set(0));
        assert_eq!(session.apply_with_placement_findings(PLACE_SYMBOL, &request).unwrap_err().code(), crate::error_codes::ErrorCode::CapExceeded);
        assert_eq!(ADVISORY_VISITS.with(std::cell::Cell::get), 0);
        assert_eq!(history_state(&session), history);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    }
}

/// The warning uses the one shared finding kind for placed revision states, naming its source.
#[test]
fn lifecycle_warn_uses_shared_finding_kind() {
    let (mut session, obsolete) = adopted_obsolete(Some(warn_on_obsolete()));
    let reply = place(&mut session, &obsolete.target, 0);
    let finding = &reply["findings"][0];
    assert_eq!(finding["kind"], PLACED_REVISION_STATE);
    assert_eq!(finding["kind"], "placed_revision_state");
    assert_eq!(finding["state_source"], "lifecycle_assessment");
    let expected = session.snapshot().unwrap().placed_revision_states();
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].state_source, StateSource::LifecycleAssessment);
    assert_eq!(reply["findings"], json!(expected));
    let keys: Vec<&str> = finding.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys.len(), 8, "{keys:?}");
}

/// No adopted assessment, an `allow` state or an unmapped state places with no finding.
#[test]
fn place_allowed_when_no_assessment() {
    let (mut session, _, draft, _) = placed();
    assert!(session.inspect()["findings"].is_null());
    let reply = place(&mut session, &draft.target, 20_000_000);
    assert!(reply.get("findings").is_none());
    assert_eq!(session.snapshot().unwrap().components().count(), 2);

    let (mut allowed, obsolete) = adopted_obsolete(Some(allow_all()));
    assert_eq!(allowed.snapshot().unwrap().lifecycle().on_place(&obsolete.target).map(|(_, on_place)| on_place), Some(OnPlace::Allow));
    assert!(place(&mut allowed, &obsolete.target, 0).get("findings").is_none());

    let mut unmapped = warn_on_obsolete();
    unmapped.states.retain(|state| state.id != "obsolete");
    let (mut session, obsolete) = adopted_obsolete(Some(unmapped));
    assert!(session.snapshot().unwrap().lifecycle().on_place(&obsolete.target).is_none());
    assert!(place(&mut session, &obsolete.target, 0).get("findings").is_none());
}

/// After a policy change, the read-only list shows parts placed earlier without editing them,
/// also offline without the library and in a read-only session.
#[test]
fn lifecycle_findings_lists_placed_parts() {
    use crate::SessionScope;
    let (mut session, obsolete) = adopted_obsolete(Some(allow_all()));
    place(&mut session, &obsolete.target, 0);
    assert_eq!(session.execute(FINDINGS, &json!({})).unwrap()["findings"], json!([]));
    let mut adopt = params(&session, &obsolete);
    adopt["policy"] = json!(warn_on_obsolete());
    assert_eq!(session.execute(ADOPT, &adopt).unwrap()["policy_changed"], true);

    let project = session.snapshot().unwrap();
    let saved = encode_documents(project.clone()).unwrap();
    let before = history_state(&session);
    let listed = session.execute(FINDINGS, &json!({})).unwrap();
    assert_eq!(listed["revision"], session.revision());
    assert_eq!(listed["findings"], json!(project.placed_revision_states()));
    let findings = listed["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["instance"], project.components().next().unwrap().id());
    assert_eq!(findings[0]["kind"], "placed_revision_state");
    assert_eq!(session.apply(FINDINGS, &json!({})).unwrap(), session.revision());
    assert_eq!(history_state(&session), before);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(session.execute(FINDINGS, &json!({"unexpected":true})).unwrap_err().code(), crate::error_codes::ErrorCode::InvalidParams);

    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(offline.execute(FINDINGS, &json!({})).unwrap()["findings"], listed["findings"]);
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    assert_eq!(reader.execute(FINDINGS, &json!({})).unwrap()["findings"], listed["findings"]);
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), saved);
}

/// Load the fixture with a generic part over its symbol and an obsolete assessment of the exact
/// part revision, adopted under `warn_on_obsolete`; with `symbol_too`, also one of the symbol.
fn adopted_obsolete_part(symbol_too: bool) -> (Session, PartDefinition, Assertion, Assertion) {
    let (mut documents, draft, _) = source();
    let symbol = draft.target.clone();
    let part = PartDefinition::read(
        &json!({"format":"pcbcraft-part/1","library":symbol.library,"id":"owned-part","revision":1,
        "name":"Assessed part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Lifecycle test","locator":"synthetic-native-record"},
        "symbol":{"library":symbol.library,"id":symbol.id,"revision":symbol.revision},"packages":{}})
        .to_string(),
    )
    .unwrap();
    documents.insert("parts/owned-r1.json".into(), part.encode().unwrap());
    let mut on_part = draft.clone();
    on_part.address = Reference { library: symbol.library.clone(), id: "part-assessment".into(), revision: 1 };
    on_part.target = Key { library: symbol.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: part.revision };
    on_part.state = "obsolete".into();
    on_part.reason = "Part withdrawn".into();
    documents.insert("lifecycle-assertions/part-assessment.r1.json".into(), on_part.encode().unwrap());
    let mut on_symbol = draft;
    on_symbol.address.revision = 3;
    on_symbol.state = "obsolete".into();
    on_symbol.reason = "Replaced by a newer drawing".into();
    documents.insert("lifecycle-assertions/drawing-assessment.r3.json".into(), on_symbol.encode().unwrap());
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    let mut adopt = params(&session, &on_part);
    adopt["policy"] = json!(warn_on_obsolete());
    session.execute(ADOPT, &adopt).unwrap();
    if symbol_too {
        session.execute(ADOPT, &params(&session, &on_symbol)).unwrap();
    }
    (session, part, on_part, on_symbol)
}

/// Place the exact generic part revision through the shared command and return the reply.
fn place_part(session: &mut Session, part: &PartDefinition) -> Value {
    let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
    let request = json!({"library":part.library,"definition":part.id,"definition_revision":part.revision,
        "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    session.execute(PLACE_PART, &request).unwrap()
}

/// Placing a generic part whose exact part revision is assessed `warn` reports one finding
/// naming the part revision (kind `part`), not its symbol.
#[test]
fn place_part_warns_on_part_revision() {
    let (mut session, part, on_part, _) = adopted_obsolete_part(false);
    let before = session.revision();
    let reply = place_part(&mut session, &part);
    assert_eq!(session.revision(), before + 1);
    let project = session.snapshot().unwrap();
    let placed = project.components().next().unwrap();
    let findings = reply["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["revision"], json!(on_part.target));
    assert_eq!(findings[0]["revision"]["kind"], "part");
    assert_eq!(findings[0]["instance"], placed.id());
    assert_eq!(findings[0]["assertion"], json!(on_part.address));
    assert_eq!(findings[0]["state"], "obsolete");
}

/// When both the part revision and its symbol revision are assessed `warn`, one placed instance
/// reports two findings, the part first and then the symbol, also in the read-only list.
#[test]
fn place_part_warns_on_part_and_symbol() {
    let (mut session, part, on_part, on_symbol) = adopted_obsolete_part(true);
    let reply = place_part(&mut session, &part);
    let project = session.snapshot().unwrap();
    assert_eq!(project.components().count(), 1);
    let instance = project.components().next().unwrap().id();
    let findings = reply["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["revision"], json!(on_part.target));
    assert_eq!(findings[0]["assertion"], json!(on_part.address));
    assert_eq!(findings[1]["revision"], json!(on_symbol.target));
    assert_eq!(findings[1]["revision"]["kind"], "symbol");
    assert_eq!(findings[1]["assertion"], json!(on_symbol.address));
    assert!(findings.iter().all(|finding| finding["instance"] == instance));
    assert_eq!(session.execute(FINDINGS, &json!({})).unwrap()["findings"], reply["findings"]);
}

/// Place both units in reverse order so a reply sorted by unit name cannot pass.
#[test]
fn place_part_preserves_units_and_advisories_across_inspection_modes() {
    let obsolete = |kind, id: &str| Assertion {
        format: FORMAT.into(),
        address: Reference { library: "parts-demo".into(), id: id.into(), revision: 1 },
        target: Key { library: "parts-demo".into(), kind, id: "dual-amplifier".into(), revision: 1 },
        scheme: Policy::standard().scheme,
        state: "obsolete".into(),
        reason: "Withdrawn".into(),
        provenance: Provenance { publisher: "Parts demo".into() },
    };
    let part = obsolete(Kind::Part, "part-assessment");
    let symbol = obsolete(Kind::Symbol, "symbol-assessment");
    let source = json!({"source":"fixture","documents":{
        "library.json":include_str!("../../../../../../examples/native-parts/library.json"),
        "symbols/dual-amplifier.json":include_str!("../../../../../../examples/native-parts/symbols/dual-amplifier.json"),
        "parts/dual-amplifier.json":include_str!("../../../../../../examples/native-parts/parts/dual-amplifier.json"),
        "footprints/illustrative-six-pad.json":include_str!("../../../../../../examples/native-parts/footprints/illustrative-six-pad.json"),
        "lifecycle-assertions/part-assessment.json":part.encode().unwrap(),
        "lifecycle-assertions/symbol-assessment.json":symbol.encode().unwrap()
    }});
    let setup = || {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(LOAD, &source).unwrap();
        for assertion in [&part, &symbol] {
            session.execute(ADOPT, &params(&session, assertion)).unwrap();
        }
        session
    };
    let mut inspected = setup();
    let mut plain = setup();
    let before = inspected.revision();
    let reference = Reference { library: "parts-demo".into(), id: "dual-amplifier".into(), revision: 1 };
    let digest = part_digest(inspected.libraries().resolve_part(&reference).unwrap());
    let request = json!({"library":reference.library,"definition":reference.id,"definition_revision":reference.revision,
        "definition_digest":digest,"units":["b","a"],"x_nm":0,"y_nm":0,"expected_revision":before});
    let mut calls = 0;
    crate::SESSION_INSPECTIONS.set(0);
    let reply = inspected
        .execute_with_inspector(PLACE_PART, &request, |session| {
            calls += 1;
            assert!(session.revision() > before);
            let project = session.project().unwrap();
            assert_eq!(project.all_symbols().count(), 2);
            let mut result = session.inspect();
            result["marker"] = json!(project.components().next().unwrap().id());
            result
        })
        .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(crate::SESSION_INSPECTIONS.get(), 1);
    let compact = plain.execute_without_inspection(PLACE_PART, &request).unwrap();
    assert_eq!(crate::SESSION_INSPECTIONS.get(), 1);
    assert_eq!(reply["revision"], inspected.revision());
    assert_eq!(plain.revision(), inspected.revision());
    assert_eq!(compact, json!({"revision":plain.revision(),"placed_part":reply["placed_part"]}));
    for session in [&mut inspected, &mut plain] {
        let project = session.snapshot().unwrap();
        assert_eq!(project.components().count(), 1);
        let component = project.components().next().unwrap();
        assert_eq!(reply["marker"], component.id());
        let placed = &reply["placed_part"];
        assert_eq!(placed["component"], component.id());
        assert_eq!(placed["reference"], component.reference());
        let units = placed["units"].as_array().unwrap();
        assert_eq!(units.len(), 2);
        assert_eq!(project.all_symbols().count(), 2);
        for (row, unit) in units.iter().zip(["b", "a"]) {
            let actual = project.all_symbols().find(|s| s.unit == unit).unwrap();
            assert_eq!(row["unit"], unit);
            assert_eq!(row["symbol"], actual.id());
            assert_eq!(row["display_reference"], actual.display_reference(component.reference()));
            assert_eq!(row["x_nm"], actual.position.x_nm);
            assert_eq!(row["y_nm"], actual.position.y_nm);
        }
        let findings = reply["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 2);
        for (row, assertion) in findings.iter().zip([&part, &symbol]) {
            assert_eq!(row["instance"], component.id());
            assert_eq!(row["reference"], component.reference());
            assert_eq!(row["revision"], json!(assertion.target));
            assert_eq!(row["assertion"], json!(assertion.address));
            assert_eq!(row["state"], "obsolete");
            assert_eq!(row["severity"], "warning");
        }
        assert_eq!(session.execute(FINDINGS, &json!({})).unwrap()["findings"], reply["findings"]);
    }
}

/// Placing the built-in resistor reports a finding when its exact symbol revision is assessed
/// `warn`. The assessment is published from a copy of Basic components, whose identical items
/// de-duplicate with the built-in ones.
#[test]
fn place_resistor_warns_on_assessed_symbol() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let resistor = session.libraries().latest_symbol("basic-components", "resistor").unwrap();
    let target = Key { library: "basic-components".into(), kind: Kind::Symbol, id: "resistor".into(), revision: resistor.revision() };
    let assertion = Assertion {
        format: FORMAT.into(),
        address: Reference { library: target.library.clone(), id: "resistor-assessment".into(), revision: 1 },
        target: target.clone(),
        scheme: Policy::standard().scheme,
        state: "obsolete".into(),
        reason: "Replaced by a newer drawing".into(),
        provenance: Provenance { publisher: "Lifecycle demo".into() },
    };
    let (_, mut documents) = crate::library::bundled_documents().find(|(id, _)| *id == "basic-components").unwrap();
    documents.insert("lifecycle-assertions/resistor-assessment.r1.json".into(), assertion.encode().unwrap());
    session.execute(LOAD, &json!({"source":"assessed","documents":documents})).unwrap();
    let mut adopt = params(&session, &assertion);
    adopt["policy"] = json!(warn_on_obsolete());
    session.execute(ADOPT, &adopt).unwrap();

    let reply = session.execute(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let project = session.snapshot().unwrap();
    assert_eq!(project.components().count(), 1);
    let findings = reply["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["revision"], json!(target));
    assert_eq!(findings[0]["instance"], project.components().next().unwrap().id());
    assert_eq!(findings[0]["assertion"], json!(assertion.address));
}

/// An unrecognized top-level `library/<doc>.json` document (such as an advisory document written
/// by a newer build) is refused by split decode and packed decode, naming its path.
#[test]
fn unrecognized_top_level_library_document_is_refused_in_split_and_packed_decode() {
    use crate::persistence::{Documents as ProjectDocuments, decode_packed, encode_packed_documents};
    use sha2::{Digest, Sha256};
    use std::io::{Cursor, Read, Write};
    use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

    let (session, _, _, _) = placed();
    let base = encode_documents(session.snapshot().unwrap()).unwrap();
    let unknown_path = "library/future-advisory.json";
    let unknown_bytes = br#"{"format":"pcbcraft-future-advisory/1","entries":[]}"#.to_vec();
    let expected = "library/future-advisory.json: unexpected project path";

    // Split decode refuses the unrecognized top-level library document and names its path.
    let mut split = base.clone();
    split.insert(unknown_path.into(), unknown_bytes.clone());
    assert_eq!(decode_documents(&split).unwrap_err(), expected);

    let zip_entries = |entries: &ProjectDocuments, prefix: &str| {
        let mut out = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut out);
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for (path, bytes) in entries {
                writer.start_file(format!("{prefix}{path}"), options).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        out.into_inner()
    };

    // Build a manifested archive matching what a newer build saves: `manifest.json` lists
    // `library/future-advisory.json` with its exact byte length and SHA-256 digest.
    let packed_base = encode_packed_documents(base).unwrap();
    let mut archive = ZipArchive::new(Cursor::new(&packed_base)).unwrap();
    let mut manifest_text = String::new();
    archive.by_name("manifest.json").unwrap().read_to_string(&mut manifest_text).unwrap();
    let mut manifest: Value = serde_json::from_str(&manifest_text).unwrap();
    let digest = format!("{:x}", Sha256::digest(&unknown_bytes));
    let parts = manifest["parts"].as_array_mut().unwrap();
    parts.push(json!({"path": unknown_path, "size_bytes": unknown_bytes.len(), "sha256": digest}));
    parts.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));

    let mut manifested = split.clone();
    manifested.insert("manifest.json".into(), serde_json::to_vec(&manifest).unwrap());

    // Manifested and manifest-less packed archives both refuse the document and name its path,
    // whether stored at the archive root or under a single wrapper directory.
    for prefix in ["", "bundle/"] {
        assert_eq!(decode_packed(&zip_entries(&manifested, prefix)).err().as_deref(), Some(expected), "manifested prefix={prefix:?}");
        assert_eq!(decode_packed(&zip_entries(&split, prefix)).err().as_deref(), Some(expected), "manifest-less prefix={prefix:?}");
    }

    // A manifested archive that omits the extra document from `manifest.json` is also refused
    // while naming its path.
    let mut unlisted = split;
    unlisted.insert("manifest.json".into(), manifest_text.into_bytes());
    assert_eq!(decode_packed(&zip_entries(&unlisted, "")).err().as_deref(), Some("library/future-advisory.json: unlisted manifest part"));
}

/// Build a native source with `policy_count` distinct schemes, assertions and 64-state policies
/// carrying 256-byte ASCII labels (at 32 policies: 2,048 states and 524,288 label bytes).
fn many_policies_fixture(policy_count: usize) -> (Documents, Vec<(Assertion, Policy)>) {
    let (mut documents, draft, _) = source();
    let symbol = draft.target.clone();
    let mut pairs = Vec::with_capacity(policy_count);
    for index in 0..policy_count {
        let part = PartDefinition::read(
            &json!({"format":"pcbcraft-part/1","library":symbol.library,"id":format!("part-{index:02}"),"revision":1,
            "name":format!("Part {index:02}"),"license":"MIT OR Apache-2.0",
            "source":{"kind":"original","reference":"Lifecycle test","locator":"synthetic-native-record"},
            "symbol":{"library":symbol.library,"id":symbol.id,"revision":symbol.revision},"packages":{}})
            .to_string(),
        )
        .unwrap();
        documents.insert(format!("parts/part-{index:02}.r1.json"), part.encode().unwrap());
        let scheme = Reference { library: symbol.library.clone(), id: format!("scheme-{index:02}"), revision: 1 };
        let assertion = Assertion {
            format: FORMAT.into(),
            address: Reference { library: symbol.library.clone(), id: format!("assessment-{index:02}"), revision: 1 },
            target: Key { library: symbol.library.clone(), kind: Kind::Part, id: part.id, revision: part.revision },
            scheme: scheme.clone(),
            state: "state-63".into(),
            reason: format!("Assessment {index:02}"),
            provenance: Provenance { publisher: "Lifecycle demo".into() },
        };
        documents.insert(format!("lifecycle-assertions/assessment-{index:02}.r1.json"), assertion.encode().unwrap());
        let states = (0..MAX_STATES)
            .map(|s| {
                let prefix = format!("P{index:02}-S{s:02}-");
                let label = format!("{prefix}{}", "a".repeat(MAX_LABEL_CHARS - prefix.len()));
                assert_eq!(label.len(), MAX_LABEL_CHARS);
                State { id: format!("state-{s:02}"), label, disposition: Disposition::Obsolete, on_place: OnPlace::Allow }
            })
            .collect();
        pairs.push((assertion, Policy { scheme, states }));
    }
    (documents, pairs)
}

/// Incremental `StorageCheck` produces the exact canonical bytes of `Assessments::encode`
/// across empty policies, single-policy and full 32x64-state payloads, and `AdoptionJob`
/// serializes at most one assertion or policy per step without re-encoding inside `DocumentsEncoder`.
#[test]
fn incremental_adoption_encodes_each_lifecycle_record_once_without_full_reencode() {
    use super::adoption::{FULL_ENCODE_CALLS, StorageCheck};
    use crate::persistence::DocumentsEncoder;

    // 1. Byte-for-byte canonical match for empty policies (unknown scheme) and standard policy.
    let (mut docs, mut unknown, _) = source();
    unknown.address.revision = 3;
    unknown.scheme = Reference { library: "lifecycle-demo".into(), id: "unmapped-scheme".into(), revision: 1 };
    docs.insert("lifecycle-assertions/unmapped.r3.json".into(), unknown.encode().unwrap());
    let mut empty_policy_session = Session::default();
    empty_policy_session.apply("project.new", &json!({})).unwrap();
    empty_policy_session.execute(LOAD, &json!({"source":"fixture","documents":docs})).unwrap();
    empty_policy_session.execute(ADOPT, &params(&empty_policy_session, &unknown)).unwrap();
    let empty_policies = empty_policy_session.snapshot().unwrap().lifecycle().clone();
    let mut check = StorageCheck::new(&empty_policies);
    let incremental_empty = loop {
        if let Some(bytes) = check.step(&mut (0, 0)).unwrap() {
            break bytes;
        }
    };
    assert_eq!(incremental_empty, empty_policies.encode().unwrap());

    // 2. Full 32 policies x 64 states x 256-byte ASCII labels (2,048 states, 524,288 label bytes).
    const POLICIES: usize = 32;
    let (documents, pairs) = many_policies_fixture(POLICIES);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"fixture","documents":documents})).unwrap();

    // Seed all 32 assertions and 32 policies via the native document loader so the adoption
    // under test mutates policy 0 with all 32 policies already present.
    let mut seed_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let seed_lifecycle = json!({
        "assertions": pairs.iter().map(|(assertion, _)| assertion).collect::<Vec<_>>(),
        "policies": pairs.iter().map(|(_, policy)| policy).collect::<Vec<_>>(),
    });
    seed_docs.insert("library/lifecycle.json".into(), serde_json::to_vec_pretty(&seed_lifecycle).unwrap());
    session.open_snapshot(decode_documents(&seed_docs).unwrap());

    let (target_assertion, mut updated_policy) = pairs[0].clone();
    updated_policy.states[63].on_place = OnPlace::Warn;
    let mut request = params(&session, &target_assertion);
    request["policy"] = json!(updated_policy);

    let mut job = session.prepare_lifecycle_adoption(request).unwrap();
    let mut step_work = Vec::new();
    let mut total_full_encode_calls = 0usize;
    let prepared = loop {
        FULL_ENCODE_CALLS.with(|calls| calls.set(0));
        let outcome = job.step().unwrap();
        let full_calls = FULL_ENCODE_CALLS.with(std::cell::Cell::get);
        let (records, states) = job.last_step_lifecycle_work();
        assert_eq!(full_calls, 0, "no adoption step, including native completion, may re-encode the full lifecycle document");
        assert!(records <= 1, "one incremental step serialized {records} lifecycle records");
        assert!(states <= MAX_STATES, "one incremental step serialized {states} policy states");
        step_work.push((records, states));
        total_full_encode_calls += full_calls;
        if let Some(prepared) = outcome {
            break prepared;
        }
    };
    // Neither StorageCheck, DocumentsEncoder nor native completion ever calls Assessments::encode.
    assert_eq!(total_full_encode_calls, 0);
    let total_records: usize = step_work.iter().map(|(records, _)| *records).sum();
    let total_states: usize = step_work.iter().map(|(_, states)| *states).sum();
    assert_eq!(step_work.iter().map(|(records, _)| *records).max(), Some(1));
    assert_eq!(step_work.iter().map(|(_, states)| *states).max(), Some(MAX_STATES));
    assert_eq!(total_records, POLICIES + POLICIES, "every assertion and policy must be encoded once, not twice");
    assert_eq!(total_states, POLICIES * MAX_STATES, "every policy state must be encoded once across 32 steps");

    // Verify DocumentsEncoder::with_preencoded_lifecycle directly: zero Assessments::encode calls
    // and exact byte-for-byte match with encode_documents on the committed snapshot.
    let before_commit = session.snapshot().unwrap();
    session.commit_lifecycle_adoption(prepared).unwrap();
    let committed = session.snapshot().unwrap();
    let mut check = StorageCheck::new(committed.lifecycle());
    let preencoded = loop {
        if let Some(bytes) = check.step(&mut (0, 0)).unwrap() {
            break bytes;
        }
    };
    let canonical = encode_documents(committed.clone()).unwrap();
    assert_eq!(preencoded, canonical["library/lifecycle.json"]);

    FULL_ENCODE_CALLS.with(|calls| calls.set(0));
    let mut encoder = DocumentsEncoder::with_preencoded_lifecycle(committed.clone(), preencoded);
    let encoded_docs = loop {
        if let Some(docs) = encoder.step(256).unwrap() {
            break docs;
        }
    };
    assert_eq!(FULL_ENCODE_CALLS.with(std::cell::Cell::get), 0, "DocumentsEncoder must not re-encode pre-encoded lifecycle bytes");
    assert_eq!(encoder.lifecycle_encode_work(), (0, 0));
    assert_eq!(encoded_docs, canonical);
    assert_eq!(decode_documents(&encoded_docs).unwrap().lifecycle(), committed.lifecycle());

    // Dropping a job mid-StorageCheck or after StorageCheck (during DocumentsEncoder) edits nothing.
    session.open_snapshot(before_commit.clone());
    let before_history = history_state(&session);
    for (stop_after, expect_documents) in [(1usize, false), (POLICIES + 2, false), (POLICIES + POLICIES + 2, true)] {
        let mut cancel_request = params(&session, &target_assertion);
        cancel_request["policy"] = json!(updated_policy);
        let mut canceled = session.prepare_lifecycle_adoption(cancel_request).unwrap();
        for _ in 0..stop_after {
            assert!(canceled.step().unwrap().is_none(), "job finished before step {stop_after}");
        }
        assert_eq!(canceled.in_documents_phase(), expect_documents, "phase mismatch at step {stop_after}");
        drop(canceled);
        assert_eq!(history_state(&session), before_history);
        assert!(Arc::ptr_eq(&before_commit, &session.snapshot().unwrap()));
    }
}
