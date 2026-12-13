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
    for (model, bytes, redistribution) in records {
        documents.insert(format!("models/{model}.json"), record(model, bytes, redistribution).encode().unwrap());
    }
    let source = NativeSource::load(&documents).unwrap().with_model_reader(move |record: &ModelRecord| {
        reads.fetch_add(1, Ordering::SeqCst);
        library.get(&record.geometry.sha256).cloned().ok_or_else(|| "not in this library".into())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    for (index, part) in parts.iter().enumerate() {
        place_with_footprint(&mut session, part.id, index);
    }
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
