//! A native symbol's own `source` provenance record (#847): format 9 carries it with the same
//! shape and limits as a footprint's, and every reader and writer keeps it exactly.
use super::*;
use crate::{
    PLACE_SYMBOL, Session,
    board::definition::Source,
    library::sources::{Documents, LOAD, READ_SYMBOL, symbol_digest},
    persistence::{decode_documents, encode_documents},
};
use serde_json::json;

const RESISTOR: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor-v2.json"));

/// A datasheet record using every field, as an author would write it.
fn datasheet() -> Value {
    json!({"kind":"datasheet","reference":"Example resistor datasheet, revision C, figure 2","locator":"https://example.com/resistor.pdf"})
}

/// The bundled resistor rewritten as format 9, with `source` when one is given.
fn resistor_v9(source: Option<Value>) -> Value {
    let mut file: Value = serde_json::from_str(RESISTOR).unwrap();
    file["format"] = json!(SYMBOL_FORMAT_V9);
    if let Some(source) = source {
        file["source"] = source;
    }
    file
}

/// Write a project copy, read it back and write it again, returning both encodings.
fn saved_twice(definition: &SymbolDefinition) -> (Vec<u8>, Vec<u8>, Arc<SymbolDefinition>) {
    let mut first = Vec::new();
    write_saved_copy(&mut first, definition).unwrap();
    let read = read_saved_copy(serde_json::from_slice(&first).unwrap()).unwrap();
    let mut second = Vec::new();
    write_saved_copy(&mut second, &read).unwrap();
    (first, second, read)
}

/// A format-9 symbol keeps its record through parsing and the project's saved copy, byte for
/// byte; without one it writes no `source` key and also reads back byte for byte.
#[test]
fn format_9_round_trips_a_symbol_source_exactly() {
    let mut symbol = parse_symbol(&resistor_v9(Some(datasheet())).to_string()).unwrap();
    symbol.library = "datasheets".into();
    assert_eq!(symbol.format(), SYMBOL_FORMAT_V9);
    assert_eq!(serde_json::to_value(symbol.source.as_ref().unwrap()).unwrap(), datasheet());
    let (first, second, read) = saved_twice(&symbol);
    assert_eq!(first, second, "an unchanged save is byte-identical");
    assert_eq!(*read, symbol);
    assert_eq!(serde_json::from_slice::<Value>(&first).unwrap()["source"], datasheet());

    let mut bare = parse_symbol(&resistor_v9(None).to_string()).unwrap();
    bare.library = "datasheets".into();
    assert_eq!(bare.source, None);
    let (first, second, read) = saved_twice(&bare);
    assert_eq!(first, second);
    assert_eq!(read.source, None);
    assert!(serde_json::from_slice::<Value>(&first).unwrap().get("source").is_none());
}

/// Earlier formats write exactly what they wrote before: no symbol gains a `source` key.
#[test]
fn symbols_without_a_source_keep_their_saved_bytes() {
    for symbol in basic_components().symbols() {
        let (first, second, _) = saved_twice(symbol);
        assert_eq!(first, second, "{}", symbol.id);
        assert!(!String::from_utf8(first).unwrap().contains("\"source\""), "{}", symbol.id);
    }
}

/// The record follows the footprint rules: three nonempty, trimmed single-line strings of at
/// most 64, 2,048 and 1,024 UTF-8 bytes, no other fields, and only in format 9.
#[test]
fn symbol_source_validation_mirrors_footprint_source_validation() {
    let refused = |file: Value| parse_symbol(&file.to_string()).unwrap_err();
    let with = |field: &str, value: Value| {
        let mut source = datasheet();
        source[field] = value;
        resistor_v9(Some(source))
    };
    let mut older = resistor_v9(Some(datasheet()));
    older["format"] = json!(SYMBOL_FORMAT_V8);
    assert!(refused(older).contains("source provenance requires pcbcraft-symbol/9"));
    assert!(refused(resistor_v9(Some(Value::Null))).contains("Omit source provenance"));

    for (field, max) in Source::LIMITS {
        let at_limit = with(field, json!("é".repeat(max / 2)));
        assert!(parse_symbol(&at_limit.to_string()).is_ok(), "{field} at {max} bytes");
        let over = "é".repeat(max / 2) + "x";
        for bad in [String::new(), format!(" {field}"), format!("{field}\nnext"), over] {
            let source: Source = serde_json::from_value(with(field, json!(bad))["source"].clone()).unwrap();
            assert!(!source.valid(), "a footprint refuses {field} {bad:?} too");
            assert!(refused(with(field, json!(bad))).contains(&format!("source {field} must be 1 to {max} UTF-8 bytes")), "{field} {bad:?}");
        }
    }
    let mut missing = datasheet();
    missing.as_object_mut().unwrap().remove("locator");
    assert!(refused(resistor_v9(Some(missing))).contains("missing field `locator`"));
    assert!(refused(with("url", json!("https://example.com"))).contains("unknown field"));
}

/// Library inspection reports the record for a catalog revision and for the copy pinned by a
/// placement, and a project save that changes nothing reproduces the pinned bytes exactly.
#[test]
fn inspection_and_project_pins_report_the_symbol_source() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let documents = Documents::from([
        (
            "library.json".into(),
            json!({"format":"pcbcraft-library/1","id":"datasheets","name":"Datasheets","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("symbols/resistor.json".into(), serde_json::to_string_pretty(&resistor_v9(Some(datasheet()))).unwrap()),
    ]);
    session.execute(LOAD, &json!({"source":"personal","documents":documents})).unwrap();
    let address = json!({"library":"datasheets","definition":"resistor","definition_revision":2});
    let catalog = session.execute(READ_SYMBOL, &address).unwrap();
    assert_eq!(catalog["definition"]["source"], datasheet());
    assert_eq!(catalog["definition"]["format"], SYMBOL_FORMAT_V9);

    let definition = session.libraries().symbol("datasheets", "resistor", 2).unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"datasheets","definition":"resistor","definition_revision":2,"definition_digest":symbol_digest(&definition).unwrap(),
                "x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let project = session.snapshot().unwrap();
    let placed = session.execute(READ_SYMBOL, &json!({"symbol":project.symbols()[0].id()})).unwrap();
    assert_eq!(placed["definition"]["source"], datasheet());

    let saved = encode_documents(project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.symbols()[0].definition.source, definition.source);
    assert_eq!(encode_documents(reopened).unwrap(), saved, "an unchanged save is byte-identical");
}
