use super::*;
use crate::{
    PLACE_SYMBOL,
    error_codes::ErrorCode,
    library::sources::{Documents, LOAD, READ_SYMBOL, REMOVE, symbol_digest},
};
use std::sync::Arc;

const RESISTOR: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor-v2.json"));

/// A personal source whose only symbol is copied into a project when placed.
fn personal_source() -> Documents {
    Documents::from([
        ("library.json".into(), json!({"format":"pcbcraft-library/1","id":"read-demo","name":"Read demo","license":"MIT OR Apache-2.0"}).to_string()),
        ("symbols/resistor.json".into(), RESISTOR.into()),
    ])
}

/// A bundled record reads by exact address with its pin geometry, drawing and attribution,
/// and the read leaves the open project, its revision and the catalog unchanged.
#[test]
fn reads_a_bundled_library_symbol_by_record() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let generation = session.libraries().generation();
    let reply = session.execute(READ_SYMBOL, &json!({"library":"basic-components","definition":"inductor","definition_revision":2})).unwrap();
    assert_eq!(reply["source"], "library");
    assert_eq!(reply["revision"], json!(revision));
    assert_eq!(reply["license"], "MIT OR Apache-2.0");
    let definition = &reply["definition"];
    assert_eq!((&definition["library"], &definition["id"], &definition["revision"]), (&json!("basic-components"), &json!("inductor"), &json!(2)));
    assert_eq!(definition["reference_prefix"], "L");
    assert!(definition.get("terminals").is_none());
    let unit = &definition["units"][0];
    assert_eq!(unit["id"], "main");
    assert_eq!(unit["drawing"].as_array().unwrap().len(), 4);
    assert_eq!(unit["drawing"][0]["type"], "graphic");
    let pins = unit["pins"].as_array().unwrap();
    assert_eq!(pins.len(), 2);
    assert_eq!(
        pins[0],
        json!({"number":"1","name":null,"electrical_type":"passive","x_nm":0,"y_nm":-6_350_000,"orientation":"down","length_nm":2_286_000,
            "appearance":{"orientation":"down","length_nm":2_286_000,"style":"line","show_name":false,"show_number":false,"name_height_nm":800_000,"number_height_nm":650_000},
            "alternates":[]})
    );
    assert_eq!((&pins[1]["orientation"], &pins[1]["y_nm"]), (&json!("up"), &json!(6_350_000)));
    // Legacy pins without a native appearance report their position but no lead geometry.
    let legacy = session.execute(READ_SYMBOL, &json!({"library":"basic-components","definition":"resistor","definition_revision":2})).unwrap();
    let legacy_pin = &legacy["definition"]["units"][0]["pins"][0];
    assert_eq!((&legacy_pin["x_nm"], &legacy_pin["orientation"], &legacy_pin["length_nm"]), (&json!(-5_080_000), &Value::Null, &Value::Null));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.libraries().generation(), generation);
}

/// A placed symbol reads the definition pinned in the project, even after its only source is
/// removed and the library address no longer resolves. No read creates a revision or history.
#[test]
fn reads_a_placed_symbols_pinned_definition_after_its_source_is_removed() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"personal","documents":personal_source()})).unwrap();
    let definition = session.libraries().symbol("read-demo", "resistor", 2).unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"read-demo","definition":"resistor","definition_revision":2,"definition_digest":symbol_digest(&definition).unwrap(),
                "x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.execute(REMOVE, &json!({"source":"personal"})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let placed = &before.symbols()[0];
    let address = json!({"library":"read-demo","definition":"resistor","definition_revision":2});
    assert_eq!(session.execute(READ_SYMBOL, &address).unwrap_err().code(), ErrorCode::NotFound);

    let reply = session.execute(READ_SYMBOL, &json!({"symbol":placed.id()})).unwrap();
    assert_eq!(reply["source"], "project");
    assert_eq!(reply["revision"], json!(revision));
    assert_eq!(reply["instance"]["symbol"], json!(placed.id()));
    assert_eq!(reply["instance"]["part_instance"], json!(placed.component_id()));
    assert_eq!(reply["instance"]["unit"], "main");
    let definition = &reply["definition"];
    assert_eq!((&definition["library"], &definition["id"], &definition["revision"]), (&json!("read-demo"), &json!("resistor"), &json!(2)));
    assert_eq!(definition["provenance"]["license"], "MIT OR Apache-2.0");
    let pins = definition["units"][0]["pins"].as_array().unwrap();
    assert_eq!(pins.iter().map(|pin| pin["number"].as_str().unwrap()).collect::<Vec<_>>(), ["1", "2"]);
    assert_eq!((&pins[1]["x_nm"], &pins[1]["electrical_type"]), (&json!(5_080_000), &json!("passive")));
    // The same read through `apply` is accepted and changes nothing either.
    assert_eq!(session.apply(READ_SYMBOL, &json!({"symbol":placed.id()})).unwrap(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
}

/// Unknown addresses are not found; a placed-symbol read needs a project; mixed or partial
/// addresses are refused before any lookup.
#[test]
fn unknown_and_malformed_addresses_are_refused() {
    let mut session = Session::default();
    let unopened = session.execute(READ_SYMBOL, &json!({"symbol":"symbol-1"})).unwrap_err();
    assert_eq!(unopened.code(), ErrorCode::Unavailable);
    session.apply("project.new", &json!({})).unwrap();
    let revision = session.revision();
    for (params, code) in [
        (json!({"symbol":"symbol-999"}), ErrorCode::NotFound),
        (json!({"library":"basic-components","definition":"no-such-symbol","definition_revision":1}), ErrorCode::NotFound),
        (json!({"library":"basic-components","definition":"inductor","definition_revision":999}), ErrorCode::NotFound),
        (json!({}), ErrorCode::InvalidParams),
        (json!({"library":"basic-components","definition":"inductor"}), ErrorCode::InvalidParams),
        (json!({"symbol":"symbol-1","library":"basic-components","definition":"inductor","definition_revision":2}), ErrorCode::InvalidParams),
        (json!({"symbol":"not-a-symbol"}), ErrorCode::InvalidParams),
    ] {
        let error = session.execute(READ_SYMBOL, &params).unwrap_err();
        assert_eq!(error.code(), code, "{params}: {error}");
    }
    assert_eq!(session.revision(), revision);
}

/// Drawing hosts get the definition that the command describes: the pinned one and its unit for a
/// placed symbol, the loaded one for a record, and the command's errors otherwise.
#[test]
fn an_addressed_symbol_is_the_one_the_command_describes() {
    let mut session = Session::default();
    let record = json!({"library":"basic-components","definition":"inductor","definition_revision":2});
    let (loaded, unit) = session.addressed_symbol(&record).unwrap();
    assert_eq!((loaded.id.as_str(), loaded.revision(), unit), ("inductor", 2, None));
    session.apply("project.new", &json!({})).unwrap();
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let placed = session.project().unwrap().symbols()[0].clone();
    let (pinned, unit) = session.addressed_symbol(&json!({"symbol":placed.id()})).unwrap();
    assert!(Arc::ptr_eq(&pinned, &placed.definition));
    assert_eq!(unit.as_deref(), Some(placed.unit_id()));
    let mut with_null = record.clone();
    with_null["symbol"] = Value::Null;
    for params in [
        json!({}),
        with_null,
        json!({"symbol":"not-a-symbol"}),
        json!({"symbol":placed.id(),"unit":"main"}),
        json!({"symbol":"symbol-999"}),
        json!({"library":"basic-components","definition":"none","definition_revision":1}),
    ] {
        let error = session.addressed_symbol(&params).unwrap_err();
        assert_eq!(error.code(), session.execute(READ_SYMBOL, &params).unwrap_err().code(), "{params}");
    }
}
