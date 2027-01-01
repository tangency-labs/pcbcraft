//! Model states: each placed footprint reports exactly one state, built here only through
//! shared commands and ordinary saves, as `docs/design/3d-model-records.md#model-states` lists.
use super::*;
use crate::{
    board::model_states::INSPECT_MODEL_STATES,
    persistence::{decode_packed, encode_packed},
};

/// A STEP file the reader accepts, with one solid.
const BOX: &[u8] = include_bytes!("../../../../../geometry/tests/fixtures/step/box.step");

/// [`BOX`] with a second, empty solid that the reader refuses as `#900`.
fn refused_solid() -> Vec<u8> {
    let text = String::from_utf8(BOX.to_vec()).unwrap().replace("\r\n", "\n");
    let footer = "ENDSEC;\nEND-ISO-10303-21;";
    let spliced = text.replacen("('box',(#159,#167", "('box',(#159,#900,#167", 1).replacen(
        footer,
        &format!("#900=SHELL_BASED_SURFACE_MODEL('',(#901));\n#901=CLOSED_SHELL('',());\n{footer}"),
        1,
    );
    assert!(spliced.contains("#159,#900,#167") && spliced.contains("#901=CLOSED_SHELL"));
    spliced.into_bytes()
}

/// One library part: its id and its package's model binding, or `Null` for none.
struct Part<'a> {
    id: &'a str,
    model: Json,
}

/// A part bound to model record `model` revision 1 of `parts-demo`.
fn bound(id: &str) -> Json {
    json!({"kind":"library","definition":{"library":"parts-demo","id":id,"revision":1}})
}

/// Install `parts` with the model records `records` (each describing its bytes), answer byte
/// requests from `library` by SHA-256, counting each in `reads`, then place each part and its
/// footprint, in order.
fn board(parts: &[Part], records: &[(&str, &[u8], &str)], library: BTreeMap<String, Vec<u8>>, reads: Arc<AtomicUsize>) -> Session {
    let records: Vec<_> = records.iter().map(|(model, bytes, redistribution)| record(model, bytes, redistribution)).collect();
    let mut session = unplaced_board(parts, &records, library, reads);
    for (index, part) in parts.iter().enumerate() {
        place_with_footprint(&mut session, part.id, index);
    }
    session
}

/// Install `parts` and `records` as [`board`] does, without placing any part.
fn unplaced_board(parts: &[Part], records: &[ModelRecord], library: BTreeMap<String, Vec<u8>>, reads: Arc<AtomicUsize>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut documents = documents();
    let template: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    for part in parts {
        let mut document = template.clone();
        document["id"] = json!(part.id);
        if !part.model.is_null() {
            document["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
            document["packages"]["0603"]["model"] = part.model.clone();
        }
        documents.insert(format!("parts/{}.json", part.id), document.to_string());
    }
    for record in records {
        documents.insert(format!("models/{}.json", record.id), record.encode().unwrap());
    }
    let source = NativeSource::load(&documents).unwrap().with_model_reader(move |record: &ModelRecord| {
        reads.fetch_add(1, Ordering::SeqCst);
        library.get(&record.geometry.sha256).cloned().ok_or_else(|| "not in this library".into())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    session
}

/// Place library part `id` and its assigned footprint, 10 mm right per `index`.
fn place_with_footprint(session: &mut Session, id: &str, index: usize) {
    let reference = Reference { library: "parts-demo".into(), id: id.into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let x_nm = 10_000_000 * index as i64;
    let params = json!({"library":"parts-demo","definition":id,"definition_revision":1,"package":"0603",
        "definition_digest":sources::part_digest(resolved),"x_nm":x_nm,"y_nm":0});
    apply(session, PLACE_PART, params);
    let component = session.project().unwrap().components.values().last().unwrap().id();
    apply(session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x_nm,"y_nm":0}));
}

/// `(reference, state, mode)` of each footprint, in board order, as the shared command reports.
fn states(session: &mut Session) -> Vec<(String, String, Option<String>)> {
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let rows = reply["model_states"]["footprints"].as_array().unwrap();
    rows.iter()
        .map(|row| {
            (row["reference"].as_str().unwrap().to_owned(), row["state"].as_str().unwrap().to_owned(), row["mode"].as_str().map(str::to_owned))
        })
        .collect()
}

/// The reported state of the footprint whose reference is `reference`.
fn state_of(session: &mut Session, reference: &str) -> String {
    states(session).into_iter().find(|(name, _, _)| name == reference).unwrap().1
}

/// Linked models report each state their record and library bytes give, in the contract's
/// order; a model never blocks electrical editing.
#[test]
fn each_linked_footprint_reports_its_model_state() {
    let refused = refused_solid();
    let other = b"ISO-10303-21;\n/* not the recorded bytes */\nEND-ISO-10303-21;\n".to_vec();
    let parts = [
        Part { id: "plain", model: Json::Null },
        Part { id: "fiducial", model: json!({"kind":"no_body"}) },
        Part { id: "lost", model: bound("lost-body") },
        Part { id: "offline", model: bound("offline-body") },
        Part { id: "changed", model: bound("changed-body") },
        Part { id: "junk", model: bound("junk-body") },
        Part { id: "partial", model: bound("partial-body") },
        Part { id: "box", model: bound("box-body") },
    ];
    let records = [
        ("offline-body", TALL, "allowed"),
        ("changed-body", WIDE, "allowed"),
        ("junk-body", BODY, "allowed"),
        ("partial-body", refused.as_slice(), "allowed"),
        ("box-body", BOX, "unknown"),
    ];
    let mut held = library(&[BODY, refused.as_slice(), BOX]);
    held.insert(format!("{:x}", Sha256::digest(WIDE)), other);
    let mut session = board(&parts, &records, held, Arc::default());
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let report = &reply["model_states"];
    let rows = report["footprints"].as_array().unwrap();
    let got: Vec<_> = rows.iter().map(|row| row["state"].as_str().unwrap()).collect();
    assert_eq!(
        got,
        ["unbound", "no_body", "record_missing", "geometry_unavailable", "hash_mismatch", "unreadable", "unreadable", "bound"],
        "{reply:#}"
    );
    assert!(rows.iter().all(|row| row["footprint"].as_str().unwrap().starts_with("footprint-") && row["component"].is_string()));
    assert_eq!(rows[2]["model"], json!({"library":"parts-demo","id":"lost-body","revision":1}));
    assert!(rows[2].get("mode").is_none(), "an unpinned record has no storage mode");
    assert!(rows[6]["reason"].as_str().unwrap().contains("#900"), "{}", rows[6]);
    // An `unknown` record stays linked even with an Embed default, and is still checked.
    assert_eq!(rows[7]["mode"], "link");
    assert!(rows[7].get("reason").is_none());
    assert_eq!(
        report["counts"],
        json!({"no_body":1,"unbound":1,"record_missing":1,"geometry_unavailable":1,"hash_mismatch":1,"unreadable":2,"bound":1})
    );
    assert_eq!(reply["revision"], json!(session.revision()));

    // Reading changes nothing, and electrical editing continues with every state present.
    let revision = session.revision();
    assert_eq!(session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap(), reply, "a second check differs");
    assert_eq!(session.revision(), revision);
    place_with_footprint(&mut session, "plain", parts.len());
    assert_eq!(states(&mut session).len(), parts.len() + 1);
}

/// Embedded models are checked from the project's own bytes: present and readable bytes are
/// `bound` offline, missing bytes `geometry_unavailable`, and bytes that differ `hash_mismatch`,
/// in a folder or an archive. The project still opens and saves.
#[test]
fn embedded_bytes_report_their_state_after_reopening() {
    let parts = [Part { id: "box", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    assert_eq!(states(&mut session), [("R1".to_owned(), "bound".to_owned(), Some("embed".to_owned()))]);

    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut tampered = native.clone();
    tampered.insert(asset(BOX), WIDE.to_vec());
    session.open_snapshot(decode_documents(&tampered).unwrap());
    assert_eq!(state_of(&mut session, "R1"), "hash_mismatch");
    let mut missing = native.clone();
    missing.remove(&asset(BOX));
    session.open_snapshot(decode_documents(&missing).unwrap());
    assert_eq!(state_of(&mut session, "R1"), "geometry_unavailable");

    // An archive whose asset differs from its manifest entry opens without it, as a mismatch.
    let mut entries = unzip(&encode_packed(decode_documents(&native).unwrap()).unwrap());
    entries.insert(asset(BOX), WIDE.to_vec());
    let unpacked = decode_packed(&zip(&entries)).unwrap();
    assert!(unpacked.project.asset_payload(&asset(BOX)).is_none());
    session.open_snapshot(unpacked.project);
    assert_eq!(state_of(&mut session, "R1"), "hash_mismatch");
    let mut entries = unzip(&encode_packed(decode_documents(&native).unwrap()).unwrap());
    entries.remove(&asset(BOX));
    session.open_snapshot(decode_packed(&zip(&entries)).unwrap().project);
    assert_eq!(state_of(&mut session, "R1"), "geometry_unavailable");
}

/// A canceled job reports nothing, and the editor's capture reads no model bytes.
#[test]
fn capture_reads_nothing_and_a_canceled_job_reports_nothing() {
    let parts = [Part { id: "box", model: bound("box-body") }];
    let reads = Arc::new(AtomicUsize::new(0));
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), reads.clone());
    reads.store(0, Ordering::SeqCst);
    let mut job = session.model_states_job(&json!({})).unwrap();
    assert_eq!((reads.load(Ordering::SeqCst), job.progress().total), (0, 1));
    job.cancellation().store(true, Ordering::Release);
    assert!(job.step());
    assert!(job.take_report().is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_eq!(state_of(&mut session, "R1"), "bound");
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// Two Embed records naming the same SHA-256 with different sizes: the bytes match one, which
/// keeps them, and only the other reports `hash_mismatch`, not `geometry_unavailable`.
#[test]
fn a_record_whose_size_differs_from_shared_bytes_reports_a_mismatch() {
    let parts = [Part { id: "box", model: bound("box-body") }, Part { id: "wrong", model: bound("wrong-body") }];
    let mut wrong = serde_json::to_value(record("wrong-body", BOX, "allowed")).unwrap();
    wrong["geometry"]["size_bytes"] = json!(BOX.len() + 1);
    let records = [record("box-body", BOX, "allowed"), serde_json::from_value(wrong).unwrap()];
    let mut session = unplaced_board(&parts, &records, library(&[BOX]), Arc::default());
    place_with_footprint(&mut session, "box", 0);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    // Placing a part whose model cannot be embedded is not refused; it stays Embed without bytes.
    place_with_footprint(&mut session, "wrong", 1);
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let rows = reply["model_states"]["footprints"].as_array().unwrap();
    let got: Vec<_> = rows.iter().map(|row| (row["state"].as_str().unwrap(), row["mode"].as_str().unwrap())).collect();
    assert_eq!(got, [("bound", "embed"), ("hash_mismatch", "embed")], "{reply:#}");
    assert!(rows[1]["reason"].as_str().unwrap().contains(&format!("{} bytes", BOX.len())), "{}", rows[1]);
}

/// A footprint whose component was deleted after the update baseline keeps its component and
/// accepted reference in the report while it waits for review, and is unbound.
#[test]
fn a_footprint_pending_removal_keeps_its_identity() {
    let parts = [Part { id: "box", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let component = session.project().unwrap().components.values().next().unwrap().id();
    apply(&mut session, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let symbol = session.project().unwrap().symbols()[0].id();
    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    assert!(session.project().unwrap().components.is_empty());
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let row = &reply["model_states"]["footprints"][0];
    assert_eq!((&row["component"], &row["reference"], &row["state"]), (&json!(component), &json!("R1"), &json!("unbound")), "{reply:#}");
}

#[test]
fn footprint_default_only_fills_packages_without_an_explicit_choice() {
    let parts = [
        Part { id: "plain", model: Json::Null },
        Part { id: "fiducial", model: json!({"kind":"no_body"}) },
        Part { id: "override", model: bound("box-body") },
    ];
    let session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let mut project = session.snapshot().unwrap();
    let catalog = session.libraries();
    let chip = catalog
        .source_items("bundled-basic-components")
        .iter()
        .filter_map(|item| item.model())
        .find(|model| model.id == "chip-resistor-0603")
        .unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    for definition in board.definitions.values_mut() {
        let fp = Arc::make_mut(definition);
        crate::board::footprint_assets::default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&chip, None))).unwrap();
    }
    let models = project.placed_models_with_catalog(catalog);
    assert_eq!(models.len(), 2);
    for id in ["box-body", "chip-resistor-0603"] {
        let group = models.iter().find(|m| m.record.id == id).unwrap();
        assert_eq!(group.placements.len(), 1);
        assert!(group.read(catalog).is_ok());
    }
}

/// The 3D views show models in this order until their triangles run out, so an assigned model comes
/// before a footprint default, whatever their libraries are called. A record used both ways comes
/// twice, so that its defaults don't go before another assigned model.
#[test]
fn assigned_models_come_before_footprint_defaults() {
    let parts = [Part { id: "plain", model: Json::Null }, Part { id: "override", model: bound("box-body") }];
    let session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let catalog = session.libraries();
    for (source, id) in [("bundled-basic-components", "chip-resistor-0603"), ("native-parts", "box-body")] {
        let default = catalog.source_items(source).iter().filter_map(|item| item.model()).find(|model| model.id == id).unwrap();
        let mut project = session.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        for definition in board.definitions.values_mut() {
            let fp = Arc::make_mut(definition);
            crate::board::footprint_assets::default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&default, None))).unwrap();
        }
        let placed = |component: &str| {
            let (&owner, _) =
                project.components.iter().find(|(_, c)| c.part.as_ref().is_some_and(|part| part.resolved.definition.id == component)).unwrap();
            let footprint = project.board.footprints().iter().find(|footprint| footprint.schematic_owner() == Some(owner)).unwrap();
            (footprint.x_nm, footprint.y_nm)
        };
        let models = project.placed_models_with_catalog(catalog);
        let order: Vec<_> = models
            .iter()
            .map(|model| (model.record.id.as_str(), model.placements.iter().map(|p| (p.position.x_nm, p.position.y_nm)).collect::<Vec<_>>()))
            .collect();
        assert_eq!(order, [("box-body", vec![placed("override")]), (id, vec![placed("plain")])]);
    }
}

/// A record that is assigned to one package and the default of another is checked once.
#[test]
fn a_record_used_both_ways_is_checked_once() {
    let parts = [Part { id: "plain", model: Json::Null }, Part { id: "override", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let catalog = session.model_catalog();
    let default = catalog.source_items("native-parts").iter().filter_map(|item| item.model()).find(|model| model.id == "box-body").unwrap();
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    for definition in board.definitions.values_mut() {
        let fp = Arc::make_mut(definition);
        crate::board::footprint_assets::default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&default, None))).unwrap();
    }
    assert_eq!(project.placed_models_with_catalog(&catalog).len(), 2);
    session.open_snapshot(project);
    let mut job = session.model_states_job(&json!({})).unwrap();
    assert_eq!(job.progress().total, 1);
    assert!(job.step());
    assert_eq!(job.take_report().unwrap().counts, BTreeMap::from([(crate::board::model_states::State::Bound, 2)]));
}

/// A model that no library supplies is explained by the library it belongs to, never by the
/// bundled one or another folder, which were never expected to hold it (#2268).
#[test]
fn a_missing_model_is_explained_by_its_own_library() {
    fn reason(session: &mut Session) -> String {
        let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
        let row = &reply["model_states"]["footprints"][0];
        assert_eq!(row["state"], "geometry_unavailable");
        row["reason"].as_str().unwrap().to_owned()
    }
    let parts = [Part { id: "box", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[]), Arc::default());
    let other = json!({"format":"pcbcraft-library/1","id":"other","name":"Other","license":"MIT"}).to_string();
    let other = NativeSource::load(&[("library.json".into(), other)].into()).unwrap().with_model_reader(|_| Err("the folder is empty".into()));
    session.install_library_source("other", Arc::new(other)).unwrap();
    assert_eq!(reason(&mut session), "parts-demo: not in this library");

    // JSON documents alone, as `library.load_source` installs them, carry no model files.
    let bare = NativeSource::load(&documents()).unwrap();
    session.install_library_source("native-parts", Arc::new(bare)).unwrap();
    assert_eq!(reason(&mut session), "library parts-demo is loaded without its 3D model files");

    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    assert_eq!(reason(&mut session), "library parts-demo is not available");
}
