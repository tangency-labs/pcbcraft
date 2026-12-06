//! The symbol editor keeps a symbol's own `source` record (#847) across edits, copies and
//! export, and edits it through the same metadata transaction as the name and license.
use super::*;

const RESISTOR: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor-v2.json"));

/// A datasheet record using every field.
fn datasheet() -> Value {
    json!({"kind":"datasheet","reference":"Example resistor datasheet, revision C, figure 2","locator":"https://example.com/resistor.pdf"})
}

/// The bundled resistor as a format-9 definition with a source, pinned in library `datasheets`.
fn sourced_resistor() -> SymbolDefinition {
    let mut file: Value = serde_json::from_str(RESISTOR).unwrap();
    file["format"] = json!(library::SYMBOL_FORMAT_V9);
    file["source"] = datasheet();
    let mut symbol = library::parse_symbol(&file.to_string()).unwrap();
    symbol.library = "datasheets".into();
    symbol
}

/// Apply a metadata edit that only changes the symbol's source, keeping every other field.
fn set_source(editor: &mut Session, source: Value) -> Result<(), String> {
    let snapshot = editor.snapshot();
    let action: Action = serde_json::from_value(json!({"operation":"metadata","name":snapshot.name,
        "license":snapshot.license,"source":snapshot.source,"reference_prefix":snapshot.reference_prefix,
        "default_value":snapshot.default_value,"symbol_settings":{"behavior":snapshot.behavior,"defaults":snapshot.defaults,"source":source}}))
    .unwrap();
    editor.execute(editor.revision(), action).map(|_| ())
}

/// Editing or copying a format-9 symbol keeps its record, and export writes it back unchanged.
#[test]
fn edits_and_copies_keep_the_symbol_source() {
    let definition = sourced_resistor();
    for mut item in [Item::edit_symbol(&definition).unwrap(), Item::from_symbol(&definition).unwrap()] {
        item.license = "MIT OR Apache-2.0".into();
        assert_eq!(item.format, SOURCED_SYMBOL_FORMAT);
        assert_eq!(item.original_source, definition.source);
        let reopened = Item::decode(&item.encode().unwrap()).unwrap();
        assert_eq!(reopened.original_source, definition.source);
        let native = reopened.export_native().unwrap();
        assert_eq!((&native["format"], &native["source"]), (&json!(library::SYMBOL_FORMAT_V9), &datasheet()));
    }
}

/// Recording a source moves a new symbol draft to the format-9 envelope; an explicit null
/// clears it and keeps that envelope, and omission leaves the record alone. Invalid records
/// are refused with the footprint rule.
#[test]
fn metadata_records_and_clears_a_symbol_source() {
    let mut item = Item::new(Kind::Symbol).unwrap();
    item.license = "MIT OR Apache-2.0".into();
    let mut editor = Session::new(item, false).unwrap();
    assert_eq!(editor.snapshot().format, FORMAT);
    assert!(editor.snapshot().export_native().unwrap().get("source").is_none());

    set_source(&mut editor, datasheet()).unwrap();
    let snapshot = editor.snapshot();
    assert_eq!(snapshot.format, SOURCED_SYMBOL_FORMAT);
    assert_eq!(snapshot.export_native().unwrap()["source"], datasheet());
    assert_eq!(Item::decode(&snapshot.encode().unwrap()).unwrap().original_source, snapshot.original_source);

    let snapshot = editor.snapshot();
    let action: Action = serde_json::from_value(json!({"operation":"metadata","name":"Renamed","license":snapshot.license,
        "source":snapshot.source,"reference_prefix":snapshot.reference_prefix,"default_value":snapshot.default_value,
        "symbol_settings":{"behavior":null,"defaults":null}}))
    .unwrap();
    editor.execute(editor.revision(), action).unwrap();
    assert_eq!(editor.snapshot().export_native().unwrap()["source"], datasheet(), "omission keeps the record");

    let mut blank = datasheet();
    blank["kind"] = json!("");
    assert!(set_source(&mut editor, blank).unwrap_err().contains("source kind must be 1 to 64 UTF-8 bytes"));
    assert_eq!(editor.snapshot().export_native().unwrap()["source"], datasheet(), "a refused edit changes nothing");

    set_source(&mut editor, Value::Null).unwrap();
    let snapshot = editor.snapshot();
    assert_eq!((snapshot.format.as_str(), snapshot.original_source.as_ref()), (SOURCED_SYMBOL_FORMAT, None));
    let native = snapshot.export_native().unwrap();
    assert_eq!(native["format"], library::SYMBOL_FORMAT_V9);
    assert!(native.get("source").is_none());
}

/// A footprint draft has no symbol settings, so it cannot take a symbol source; and a symbol
/// envelope that holds a source in an older format is refused rather than exported without it.
#[test]
fn only_format_9_symbol_drafts_hold_a_symbol_source() {
    let mut item = Item::edit_symbol(&sourced_resistor()).unwrap();
    item.format = WIDE_SYMBOL_FORMAT.into();
    assert!(item.validate().is_err());
    let mut footprint = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    assert!(set_source(&mut footprint, datasheet()).unwrap_err().contains("Symbol settings require a symbol document"));
}
