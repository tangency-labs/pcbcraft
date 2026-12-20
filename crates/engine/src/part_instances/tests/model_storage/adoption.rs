//! Library updates that bring 3D models to parts already placed (`library.apply_adoption`).
use super::*;
use sources::{APPLY_ADOPTION, PREVIEW_ADOPTION};

/// A package binding to revision 1 of a model of the demo library.
fn bound(model: &str) -> Json {
    json!({"kind":"library","definition":{"library":"parts-demo","id":model,"revision":1}})
}

/// Install the demo part at revision 1 with its package bound to `before`, and at revision 2
/// bound to `after` and changed by `edit`. The records of `models` are loaded with their bytes.
fn install(session: &mut Session, before: Option<Json>, after: Option<Json>, models: &[(&str, &[u8])], edit: impl FnOnce(&mut Json)) {
    install_with(session, before, after, models, edit, |_| {});
}

/// Like [`install`], with other documents of the library changed by `more`.
fn install_with(
    session: &mut Session,
    before: Option<Json>,
    after: Option<Json>,
    models: &[(&str, &[u8])],
    edit: impl FnOnce(&mut Json),
    more: impl FnOnce(&mut BTreeMap<String, String>),
) {
    let mut documents = documents();
    let mut first: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    let mut second = first.clone();
    second["revision"] = json!(2);
    for (part, model) in [(&mut first, before), (&mut second, after)] {
        if let Some(model) = model {
            part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
            part["packages"]["0603"]["model"] = model;
        }
    }
    edit(&mut second);
    documents.insert("parts/resistor.json".into(), first.to_string());
    documents.insert("parts/resistor-r2.json".into(), second.to_string());
    for (model, bytes) in models {
        documents.insert(format!("models/{model}.json"), record(model, bytes, "allowed").encode().unwrap());
    }
    more(&mut documents);
    let held = library(&models.iter().map(|(_, bytes)| *bytes).collect::<Vec<_>>());
    let source = NativeSource::load(&documents)
        .unwrap()
        .with_model_reader(move |record: &ModelRecord| held.get(&record.geometry.sha256).cloned().ok_or_else(|| "not in this library".into()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
}

/// A project that embeds models, with one part placed at revision 1 of [`install`]'s library.
fn placed(before: Option<Json>, after: Option<Json>, models: &[(&str, &[u8])], edit: impl FnOnce(&mut Json)) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    install(&mut session, before, after, models, edit);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    place(&mut session, &[("resistor-body", BODY, "allowed")], 0);
    session
}

/// The parameters that select the one placed part.
fn selection(session: &Session) -> Json {
    let instance = session.snapshot().unwrap().components().next().unwrap().id();
    json!({"instances":[instance],"expected_revision":session.revision()})
}

/// A part placed before its library had a 3D model takes the model with an update. The edit
/// embeds the model's bytes as a new placement does, and one Undo restores the exact project.
#[test]
fn an_update_gives_a_placed_part_its_first_model() {
    let mut session = placed(None, Some(bound("resistor-body")), &[("resistor-body", BODY)], |_| {});
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    assert!(!original.contains_key(&asset(BODY)) && !original.contains_key(BODY_RECORD));

    let mut params = selection(&session);
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["fields"], json!([{"field":"model","package":"0603","before":"none","after":"parts-demo/resistor-body r1"}]));
    assert!(preview["changes"][0]["models_digest"].is_string());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    params["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &params).unwrap();

    let after = session.snapshot().unwrap();
    let (old, new) = (before.components().next().unwrap(), after.components().next().unwrap());
    assert_eq!(new.part.as_ref().unwrap().resolved.definition.revision, 2);
    assert!(Arc::ptr_eq(&old.definition, &new.definition));
    let saved = encode_documents(after).unwrap();
    assert_eq!(saved.get(&asset(BODY)).map(Vec::as_slice), Some(BODY));
    assert!(saved.contains_key(BODY_RECORD));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// The review names a replaced model, a changed alignment and a removed model.
#[test]
fn an_update_lists_each_kind_of_model_change() {
    let models: &[(&str, &[u8])] = &[("resistor-body", BODY), ("resistor-tall", TALL)];
    let mut turned = bound("resistor-body");
    turned["alignment"] = json!({"offset":{"x_nm":0,"y_nm":-250_000,"z_nm":1_000_000},"rotation_mdeg":{"x":0,"y":0,"z":90_000}});
    let body = "parts-demo/resistor-body r1";
    for (after, text, pins_a_record) in [
        (Some(bound("resistor-tall")), "parts-demo/resistor-tall r1", true),
        (Some(turned), "parts-demo/resistor-body r1, offset 0, -0.25, 1 mm, rotation 0, 0, 90°", false),
        (Some(json!({"kind":"no_body"})), "no body", false),
        (None, "none", false),
    ] {
        let mut session = placed(Some(bound("resistor-body")), after, models, |_| {});
        let params = selection(&session);
        let change = session.execute(PREVIEW_ADOPTION, &params).unwrap()["changes"][0].clone();
        assert_eq!(change["fields"], json!([{"field":"model","package":"0603","before":body,"after":text}]));
        assert_eq!(change.get("models_digest").is_some(), pins_a_record, "{text}");
    }
}

/// A model never carries another change with it, and a model whose record is missing is refused
/// by name, since the part would have no body.
#[test]
fn an_update_with_a_model_still_refuses_other_changes() {
    let refusal = |models: &[(&str, &[u8])], edit: fn(&mut Json)| {
        let mut session = placed(None, Some(bound("resistor-body")), models, edit);
        let before = session.snapshot().unwrap();
        let params = selection(&session);
        let error = session.execute(PREVIEW_ADOPTION, &params).unwrap_err().to_string();
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        error
    };
    let error = refusal(&[("resistor-body", BODY)], |part| part["packages"]["0603"]["name"] = json!("Another package"));
    assert!(error.contains("changes part semantics"), "{error}");
    let error = refusal(&[], |_| {});
    assert!(error.contains("3D model for package 0603 is not loaded: parts-demo/resistor-body r1"), "{error}");
}

/// The preview binds the content of the new model record, so Apply refuses another record that
/// is loaded at the same address afterwards.
#[test]
fn an_update_refuses_a_different_model_loaded_after_the_preview() {
    let mut session = placed(None, Some(bound("resistor-body")), &[("resistor-body", BODY)], |_| {});
    let before = session.snapshot().unwrap();
    let mut params = selection(&session);
    params["preview"] = session.execute(PREVIEW_ADOPTION, &params).unwrap()["preview"].clone();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    install(&mut session, None, Some(bound("resistor-body")), &[("resistor-body", TALL)], |_| {});
    let error = session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string();
    assert!(error.contains("no longer matches the reviewed changes"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An update that keeps a package's model also keeps the pinned record: when the library holds
/// other content at the same address, and when it no longer holds the record at all.
#[test]
fn an_update_keeps_the_model_records_already_pinned() {
    let mut raised = bound("resistor-body");
    raised["alignment"] = json!({"offset":{"x_nm":0,"y_nm":0,"z_nm":500_000}});
    let rename: fn(&mut Json) = |part| part["name"] = json!("Renamed resistor");
    for (after, edit) in [(raised, (|_| {}) as fn(&mut Json)), (bound("resistor-body"), rename)] {
        for reloaded in [&[("resistor-body", TALL)][..], &[]] {
            let before = Some(bound("resistor-body"));
            let mut session = placed(before.clone(), Some(after.clone()), &[("resistor-body", BODY)], edit);
            let pinned = encode_documents(session.snapshot().unwrap()).unwrap()[BODY_RECORD].clone();
            session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
            install(&mut session, before, Some(after.clone()), reloaded, edit);

            let mut params = selection(&session);
            let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
            assert!(preview["changes"][0].get("models_digest").is_none(), "{preview}");
            params["preview"] = preview["preview"].clone();
            session.execute(APPLY_ADOPTION, &params).unwrap();
            let saved = encode_documents(session.snapshot().unwrap()).unwrap();
            assert_eq!(saved[BODY_RECORD], pinned);
            assert_eq!(saved.get(&asset(BODY)).map(Vec::as_slice), Some(BODY));
            assert_eq!(session.snapshot().unwrap().components().next().unwrap().part.as_ref().unwrap().resolved.definition.revision, 2);
        }
    }
}

/// An update can't bring different content to a model address that the project uses, even when the same
/// edit takes the old record from its last part.
#[test]
fn an_update_never_replaces_the_content_of_a_model_address() {
    let mut session = placed(Some(bound("resistor-body")), None, &[("resistor-body", BODY)], |_| {});
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    // A second part gains the model that the first one drops, from a library with other content there.
    install_with(
        &mut session,
        Some(bound("resistor-body")),
        None,
        &[("resistor-body", TALL)],
        |_| {},
        |documents| {
            for (path, old, revision) in [("parts/other.json", "parts/resistor-r2.json", 1), ("parts/other-r2.json", "parts/resistor.json", 2)] {
                let mut part: Json = serde_json::from_str(&documents[old]).unwrap();
                part["id"] = json!("other-resistor");
                part["revision"] = json!(revision);
                documents.insert(path.into(), part.to_string());
            }
        },
    );
    let reference = Reference { library: "parts-demo".into(), id: "other-resistor".into(), revision: 1 };
    let digest = sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let params =
        json!({"library":"parts-demo","definition":"other-resistor","definition_revision":1,"definition_digest":digest,"x_nm":20_000_000,"y_nm":0});
    apply(&mut session, PLACE_PART, params);

    let before = session.snapshot().unwrap();
    let ids: Vec<_> = before.components().map(|component| component.id()).collect();
    assert_eq!(ids.len(), 2);
    let params = json!({"instances":ids,"expected_revision":session.revision()});
    let error = session.execute(PREVIEW_ADOPTION, &params).unwrap_err().to_string();
    assert!(error.contains("already uses a different 3D model at parts-demo/resistor-body r1"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A model whose record was missing when the part was placed, and is loaded now, is listed in the review.
#[test]
fn an_update_lists_an_unchanged_model_that_it_pins() {
    let rename: fn(&mut Json) = |part| part["name"] = json!("Renamed resistor");
    let body = Some(bound("resistor-body"));
    let mut session = placed(body.clone(), body.clone(), &[], rename);
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    install(&mut session, body.clone(), body, &[("resistor-body", BODY)], rename);
    let params = selection(&session);
    let change = session.execute(PREVIEW_ADOPTION, &params).unwrap()["changes"][0].clone();
    let text = "parts-demo/resistor-body r1";
    let model = json!({"field":"model","package":"0603","before":format!("{text} (not loaded)"),"after":text});
    assert!(change["fields"].as_array().unwrap().contains(&model), "{change}");
    assert!(change["models_digest"].is_string());
}
