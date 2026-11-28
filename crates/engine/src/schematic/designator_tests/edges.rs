//! Refusal and native-byte boundaries use command-generated locked projects.
use super::*;
use crate::schematic::fields::{Field, Metadata};
use std::collections::BTreeMap;

/// Capture a valid locked flat fragment or a closed child tree through the shared command.
fn locked_clipboard(tree: bool) -> (Session, Value) {
    let mut source = fixture(false);
    lock(&mut source, true);
    let root = source.project().unwrap().sheet_target().id();
    let mut args = json!({"sheet":root,"items":{"symbols":["symbol-2"],"wires":[]}});
    if tree {
        edit(&mut source, crate::hierarchy::CREATE_CHILD, json!({"sheet":root,"name":"Child","x_nm":0,"y_nm":0}));
        args["objects"] = json!([format!("sheet-symbol-{}", source.project().unwrap().subsheets[0].id)]);
    }
    args["expected_revision"] = json!(source.revision());
    let response = source.execute_fixture(clipboard::COPY, &args).unwrap();
    let envelope: Value = serde_json::from_str(response["clipboard"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/3");
    let entry: Value = serde_json::from_str(envelope["documents"][persistence::ENTRY_POINT].as_str().unwrap()).unwrap();
    // Copied fragments keep the source's held schematic UUIDs in the current format.
    assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    assert_eq!(entry["components"][0]["designator_locked"], true);
    assert!(clipboard::Fragment::from_text(&envelope.to_string()).is_ok());
    (source, envelope)
}

/// Carry valid production documents into a deliberately out-of-scope clipboard envelope.
fn replace_documents(envelope: &mut Value, source: &Session) {
    let native = documents(source);
    persistence::decode_documents(&native).unwrap();
    let text: BTreeMap<_, _> = native.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
    envelope["documents"] = serde_json::to_value(text).unwrap();
}

/// Both decode and Paste must reach the named scope/root refusal at fresh revision authority.
fn refuse(source: &Session, destination: &mut Session, envelope: &Value, reason: &str) {
    let source_snapshot = source.snapshot().unwrap();
    let source_history = (source.revision(), source.undo.len(), source.redo.len());
    let source_bytes = documents(source);
    let snapshot = destination.snapshot().unwrap();
    let history = (destination.revision(), destination.undo.len(), destination.redo.len());
    let before = documents(destination);
    let text = envelope.to_string();
    let error = clipboard::Fragment::from_text(&text).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains(reason)), "{error}");
    let error = destination.apply(clipboard::PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":destination.revision()})).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains(reason)), "{error}");
    assert!(Arc::ptr_eq(&snapshot, &destination.snapshot().unwrap()));
    assert_eq!((destination.revision(), destination.undo.len(), destination.redo.len()), history);
    assert_eq!(documents(destination), before);
    assert!(Arc::ptr_eq(&source_snapshot, &source.snapshot().unwrap()));
    assert_eq!((source.revision(), source.undo.len(), source.redo.len()), source_history);
    assert_eq!(documents(source), source_bytes);
}

/// Format 3 inherits root and ownership checks after successful lock-bearing native decoding.
/// Null and omission select flat scope; neither can disguise a hierarchy as a flat fragment.
#[test]
fn designator_lock_clipboard_v3_root_scope_and_envelope_refusals() {
    let mut destination = fixture(false);
    for tree in [false, true] {
        let (source, envelope) = locked_clipboard(tree);
        let mut control = fixture(false);
        edit(&mut control, clipboard::PASTE, json!({"text":envelope.to_string(),"x_nm":50_800_000,"y_nm":0}));
        assert!(control.project().unwrap().components().any(|part| part.designator_locked()));
        for (field, value) in [("kind", json!("board")), ("format", json!("pcbcraft-clipboard/999"))] {
            let mut bad = envelope.clone();
            bad[field] = value;
            refuse(&source, &mut destination, &bad, "Unsupported clipboard format or editor kind");
        }
        for (value, reason) in
            [(json!(uuid::Uuid::nil()), "explicit root sheet UUID"), (json!(uuid::Uuid::from_u128(1)), "root sheet is unavailable")]
        {
            let mut bad = envelope.clone();
            bad["root_sheet"] = value;
            refuse(&source, &mut destination, &bad, reason);
        }
        let mut absent = envelope.clone();
        absent.as_object_mut().unwrap().remove("root_sheet");
        let mut null = envelope.clone();
        null["root_sheet"] = Value::Null;
        if tree {
            for bad in [absent, null] {
                refuse(&source, &mut destination, &bad, "nonempty schematic fragment of the declared version");
            }
        } else {
            for flat in [absent, null] {
                assert!(clipboard::Fragment::from_text(&flat.to_string()).is_ok());
                let mut target = fixture(false);
                edit(&mut target, clipboard::PASTE, json!({"text":flat.to_string(),"x_nm":50_800_000,"y_nm":0}));
            }
            let mut disguised = envelope.clone();
            disguised["root_sheet"] = json!(source.project().unwrap().sheet_target().id());
            refuse(&source, &mut destination, &disguised, "nonempty schematic fragment of the declared version");
        }
    }
    let (_, mut envelope) = locked_clipboard(false);
    let mut board = fixture(true);
    lock(&mut board, true);
    replace_documents(&mut envelope, &board);
    refuse(&board, &mut destination, &envelope, "nonempty schematic fragment of the declared version");
    let mut orphan = fixture(false);
    lock(&mut orphan, true);
    let root = orphan.project().unwrap().sheet_target().id();
    edit(&mut orphan, crate::sheets::CREATE_SHEET, json!({"name":"Unselected root"}));
    replace_documents(&mut envelope, &orphan);
    envelope["root_sheet"] = json!(root);
    refuse(&orphan, &mut destination, &envelope, "outside its selected sheet subtree");
}

/// Fill bounded optional fields with exact UTF-8 byte counts, without exceeding character limits.
fn metadata(bytes: usize) -> Metadata {
    let mut remaining = bytes;
    let mut result = Metadata::default();
    for index in 0..64 {
        let count = remaining.min(8192);
        let mut value = "🦅".repeat(count / 4);
        match count % 4 {
            1 => value.push('a'),
            2 => value.push('é'),
            3 => value.push('€'),
            _ => {}
        }
        remaining -= count;
        result.fields.insert(uuid::Uuid::from_u128(index + 1).to_string(), Field { name: format!("Field {index}"), value });
    }
    assert_eq!(remaining, 0);
    result.validate().unwrap();
    result
}

/// Replace one instance's metadata through the same property transaction used for its lock.
fn set_metadata(session: &mut Session, symbol: &str, metadata: &Metadata) {
    let project = session.project().unwrap();
    let placement = project.symbols().iter().find(|placement| placement.id() == symbol).unwrap();
    let part = project.component(placement).unwrap();
    let params = json!({"symbol":symbol,"reference":part.reference(),"value":part.value(),"metadata":metadata});
    edit(session, SET_SYMBOL_FIELDS, params);
}

/// Build a project close to the native document limit, without retaining large undo snapshots.
fn near_document_limit() -> (Session, String, usize) {
    let mut session = fixture(false);
    for index in 2..32 {
        edit(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":index*25_400_000i64,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for symbol in &symbols[..31] {
        set_metadata(&mut session, symbol, &metadata(64 * 8192));
        let mut fresh = Session { libraries: session.libraries.clone(), ..Session::default() };
        fresh.open_snapshot(session.snapshot().unwrap());
        session = fresh;
    }
    let last = symbols[31].clone();
    set_metadata(&mut session, &last, &metadata(0));
    let base_length = identified_documents(&session)[persistence::ENTRY_POINT].len();
    (session, last, base_length)
}

/// Dry run and Apply reject a bulk field edit that grows a native document past its limit.
#[test]
fn bulk_field_edit_cannot_publish_an_unsaveable_project() {
    let (mut session, last, base_length) = near_document_limit();
    let last_metadata = metadata(persistence::MAX_DOCUMENT_BYTES - base_length);
    let key = uuid::Uuid::from_u128(64).to_string();
    let field = &last_metadata.fields[&key];
    assert_eq!(field.value, "");
    set_metadata(&mut session, &last, &last_metadata);
    assert_eq!(identified_documents(&session)[persistence::ENTRY_POINT].len(), persistence::MAX_DOCUMENT_BYTES);
    let component = session.project().unwrap().symbols()[31].component_id();
    let before = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());
    for dry_run in [true, false] {
        let params = json!({
            "edits":[{"component":component,"fields":{key.clone():{"name":field.name,"value":"x"}}}],
            "dry_run":dry_run,"expected_revision":session.revision()
        });
        let error = session.execute(crate::part_instances::SET_FIELDS, &params).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(message) if message == "Encoded instance document exceeds its size limit."), "{error}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
    }
}

/// Native size, including persisted schematic UUIDs, is independent of model validity: preview
/// refuses cap+1 without publication, ordinary Apply can publish it, and stale/invalid requests
/// still get their ordinary causes.
#[test]
fn designator_lock_real_document_limit_and_authority_precedence() {
    let (mut session, last, base_length) = near_document_limit();
    let mut calibrated = Session { libraries: session.libraries.clone(), ..Session::default() };
    calibrated.open_snapshot(session.snapshot().unwrap());
    lock(&mut calibrated, true);
    let lock_bytes = identified_documents(&calibrated)[persistence::ENTRY_POINT].len() - base_length;
    drop(calibrated);
    let payload = persistence::MAX_DOCUMENT_BYTES.checked_sub(base_length + lock_bytes).unwrap();
    set_metadata(&mut session, &last, &metadata(payload));
    assert_eq!(identified_documents(&session)[persistence::ENTRY_POINT].len(), persistence::MAX_DOCUMENT_BYTES - lock_bytes);
    let params =
        |revision| json!({"symbol":"symbol-2","reference":"R1","value":"R","designator_locked":true,"dry_run":true,"expected_revision":revision});
    let good = session.execute_fixture(SET_SYMBOL_FIELDS, &params(session.revision())).unwrap();
    assert_eq!(good["changes"][0]["after"].as_str().unwrap().len(), persistence::MAX_DOCUMENT_BYTES);
    lock(&mut session, true);
    assert_eq!(identified_documents(&session)[persistence::ENTRY_POINT].len(), persistence::MAX_DOCUMENT_BYTES);
    edit(&mut session, "edit.undo", Value::Null);
    set_metadata(&mut session, &last, &metadata(payload + 1));
    assert_eq!(identified_documents(&session)[persistence::ENTRY_POINT].len(), persistence::MAX_DOCUMENT_BYTES - lock_bytes + 1);
    let before = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());
    let error = session.execute_fixture(SET_SYMBOL_FIELDS, &params(session.revision())).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message == "Encoded instance document exceeds its size limit."), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
    lock(&mut session, true);
    assert_eq!(persistence::encode_documents(session.snapshot().unwrap()).unwrap_err(), "Encoded instance document exceeds its size limit.");
    let oversized = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());
    let error = session.execute_fixture(SET_SYMBOL_FIELDS, &params(0)).unwrap_err();
    assert_eq!(error, CommandError::StaleRevision { current: history.0 });
    let mut invalid = params(session.revision());
    invalid["reference"] = json!("R 1");
    let error = session.execute_fixture(SET_SYMBOL_FIELDS, &invalid).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("reference") && message.contains("spaces")), "{error}");
    assert!(Arc::ptr_eq(&oversized, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
}

/// Adopting a genuinely flat legacy board adds and removes native paths. Opening adopts it when
/// it gives every object a permanent UUID, so a later lock preview reports exactly the lock.
#[test]
fn designator_lock_preview_compares_migrated_save_paths() {
    let mut session = fixture(true);
    let mut historical = crate::Project::clone(&persistence::diagnostic_snapshot(session.snapshot().unwrap()));
    historical.layout = None;
    historical.numeric_id_high_water = None;
    Arc::make_mut(&mut historical.board).ownership = crate::board::identity::Ownership::Legacy;
    // The current encoder always writes the board folder; write the flat legacy format as main does.
    let native = persistence::historical_documents(Arc::new(historical), "pcbcraft-project/6");
    let opened = persistence::adopt_object_ids(persistence::decode_documents(&native).unwrap()).unwrap();
    let adopted = persistence::encode_documents(opened.without_held_ids()).unwrap();
    assert!(adopted.keys().any(|path| !native.contains_key(path)));
    assert!(native.keys().any(|path| !adopted.contains_key(path)));
    session.open_snapshot(opened);
    let before = identified_documents(&session);
    let preview = session
        .execute_fixture(
            SET_SYMBOL_FIELDS,
            &json!({"symbol":"symbol-2","reference":"R1","value":"R","designator_locked":true,"dry_run":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    assert_eq!(identified_documents(&session), before);
    lock(&mut session, true);
    // Every object already holds its UUID, so compare the preview's paths and sides exactly
    // and its proposed content as saved.
    let after = identified_documents(&session);
    let changes = preview["changes"].as_array().unwrap();
    let paths: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let expected: Vec<_> = paths
        .into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .map(|path| json!({"path":path,"before":before.get(path).map(|bytes| std::str::from_utf8(bytes).unwrap()),"after":after.contains_key(path)}))
        .collect();
    let reported: Vec<_> =
        changes.iter().map(|change| json!({"path":change["path"],"before":change["before"],"after":!change["after"].is_null()})).collect();
    assert_eq!(reported, expected);
    let mut proposed = before.clone();
    for change in changes {
        let path = change["path"].as_str().unwrap();
        match change["after"].as_str() {
            Some(text) => proposed.insert(path.into(), text.as_bytes().to_vec()),
            None => proposed.remove(path),
        };
    }
    let proposed = persistence::decode_documents(&proposed).unwrap();
    assert_eq!(persistence::encode_documents(proposed.without_held_ids()).unwrap(), documents(&session));
}
