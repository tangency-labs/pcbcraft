//! Field content and layout transactions retain geometry, history and native document ownership.
use super::*;
use crate::{
    PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session,
    persistence::{ENTRY_POINT, decode_documents, encode_documents},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Two independent instances share a definition, while their properties remain independent.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for x in [0, 25_400_000] {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// Metadata and label layout alter only their owning documents, and undo restores exact snapshots.
#[test]
fn metadata_and_appearance_are_atomic_persistent_and_instance_owned() {
    let mut s = fixture();
    let before = s.snapshot().unwrap();
    let baseline = encode_documents(before.clone()).unwrap();
    let mut metadata = Metadata::default();
    metadata.fields.insert("manufacturer".into(), Field { name: "Manufacturer".into(), value: "Example".into() });
    metadata.fields.insert(new_id().unwrap(), Field { name: "Supplier code".into(), value: "ABC123".into() });
    metadata.attributes.do_not_populate = true;
    let mut params = json!({"symbol":"symbol-2","reference":"R1","value":"4.7k","metadata":metadata,"expected_revision":s.revision()});
    s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
    let with_metadata = s.snapshot().unwrap();
    assert_eq!(with_metadata.components().nth(1).unwrap().value(), "R");
    assert!(with_metadata.components().nth(1).unwrap().metadata.is_empty());
    assert!(Arc::ptr_eq(&before.symbols()[0].definition, &with_metadata.symbols()[0].definition));
    let first = encode_documents(with_metadata.clone()).unwrap();
    assert_eq!(first.iter().filter(|(path, bytes)| baseline.get(*path) != Some(*bytes)).map(|(p, _)| p.as_str()).collect::<Vec<_>>(), [ENTRY_POINT]);
    let layouts = Layouts::from([(
        "reference".into(),
        Layout { offset: Some(Point { x_nm: 2_540_000, y_nm: -5_080_000 }), rotation: 90, ..Layout::default() },
    )]);
    params = json!({"symbol":"symbol-2","reference":"R1","value":"4.7k","field_layout":layouts,"expected_revision":s.revision()});
    let revision = s.revision();
    s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let after = s.snapshot().unwrap();
    assert_eq!(after.symbols()[0].position, before.symbols()[0].position);
    assert_eq!(after.symbols()[0].pins(), before.symbols()[0].pins());
    assert!(before.same_connectivity(&after));
    let documents = encode_documents(after.clone()).unwrap();
    assert_eq!(
        documents.iter().filter(|(path, bytes)| first.get(*path) != Some(*bytes)).map(|(p, _)| p.clone()).collect::<Vec<_>>(),
        [format!("sheets/{}.json", after.sheet_target().sheet)]
    );
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    assert!(crate::persistence::encode(after.clone()).is_err(), "legacy export must not discard fields");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&with_metadata, &s.snapshot().unwrap()));
    s.apply("edit.redo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&after, &s.snapshot().unwrap()));
    params["expected_revision"] = json!(s.revision());
    let revision = s.revision();
    s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
    assert_eq!(s.revision(), revision, "unchanged property apply is a no-op");
}

/// Invalid content/layout rejects all accompanying edits, as does stale revision ownership.
#[test]
fn invalid_fields_never_partially_edit_content_or_geometry() {
    let mut s = fixture();
    let before = s.snapshot().unwrap();
    let mut metadata = Metadata::default();
    metadata.fields.insert("manufacturer".into(), Field { name: "Reference".into(), value: "bad".into() });
    for extra in [
        json!({"metadata":metadata}),
        json!({"metadata":null}),
        json!({"field_layout":{"missing":Layout::default()}}),
        json!({"field_layout":{"reference":Layout{height_nm:-1,..Layout::default()}}}),
        json!({"field_layout":{"reference":Layout{offset:Some(Point{x_nm:i64::MIN,y_nm:0}),..Layout::default()}}}),
    ] {
        let mut params = json!({"symbol":"symbol-2","reference":"R7","value":"10k","x_nm":12_700_000,"expected_revision":s.revision()});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(s.apply(SET_SYMBOL_FIELDS, &params).is_err(), "{extra}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    assert!(
        s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R7","value":"10k","metadata":Metadata::default(),"expected_revision":0}))
            .is_err()
    );
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// New generic parts avoid assumed ratings; older pinned library revisions keep authored defaults.
#[test]
fn neutral_generic_defaults_preserve_older_revisions() {
    for (id, value, old) in [("resistor", "R", "1k"), ("capacitor", "C", "100nF")] {
        let library = crate::library::basic_components();
        assert_eq!(library.symbol(id).unwrap().default_value(), value);
        for revision in [1, 2] {
            assert_eq!(library.symbol_revision(id, revision).unwrap().default_value(), old);
        }
        assert_eq!(library.symbol(id).unwrap().pins(), library.symbol_revision(id, 2).unwrap().pins());
    }
}

/// Versions gate the new content so old vocabulary cannot silently acquire newer fields.
#[test]
fn native_versions_reject_downgraded_fields_and_null_extensions() {
    let mut s = fixture();
    let mut metadata = Metadata::default();
    metadata.attributes.exclude_from_bom = true;
    s.apply(
        SET_SYMBOL_FIELDS,
        &json!({"symbol":"symbol-2","reference":"R1","value":"R","metadata":metadata,
        "field_layout":{"value":Layout{visible:false,..Layout::default()}},"expected_revision":s.revision()}),
    )
    .unwrap();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let sheet = format!("sheets/{}.json", s.project().unwrap().sheet_target().sheet);
    for (path, key, value) in [
        (ENTRY_POINT, "format", json!("pcbcraft-project/6")),
        (ENTRY_POINT, "format", json!("pcbcraft-project/7")),
        (ENTRY_POINT, "format", json!("pcbcraft-project/9")),
        (ENTRY_POINT, "format", json!("pcbcraft-project/10")),
        (sheet.as_str(), "format", json!("pcbcraft-sheet/3")),
    ] {
        let mut docs = original.clone();
        let mut record: Value = serde_json::from_slice(&docs[path]).unwrap();
        record[key] = value;
        docs.insert(path.into(), serde_json::to_vec(&record).unwrap());
        assert!(decode_documents(&docs).is_err());
    }
}

/// A legacy metadata edit adopts the allocation watermark, and retired IDs stay reserved
/// through undo, redo and save/reopen without rewriting symbol or wire identities.
#[test]
fn legacy_metadata_upgrade_preserves_allocation_watermark_and_retired_ids() {
    let legacy = crate::persistence::decode(include_bytes!("../../../../app/tests/fixtures/two-resistors.pc")).unwrap();
    let mut s = Session::default();
    s.open_snapshot(legacy.clone());
    let highest = legacy.highest_id();
    assert_eq!(legacy.numeric_id_high_water, None);
    let mut metadata = Metadata::default();
    metadata.fields.insert("manufacturer".into(), Field { name: "Manufacturer".into(), value: "Example".into() });
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R1","value":"1k","metadata":metadata,"expected_revision":s.revision()}))
        .unwrap();
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let header: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    assert_eq!(header["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    assert_eq!(header["numeric_id_high_water"], highest);
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&legacy, &s.snapshot().unwrap());
    s.apply("edit.redo", &Value::Null).unwrap();
    s.apply(crate::DELETE_WIRE, &json!({"wire":format!("wire-{highest}"),"expected_revision":s.revision()})).unwrap();
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let restored = decode_documents(&documents).unwrap();
    assert_eq!(restored.numeric_id_high_water, Some(highest));
    assert_eq!(restored.symbols()[0].ordinal, legacy.symbols()[0].ordinal);
    let mut reopened = Session::default();
    reopened.open_snapshot(restored);
    reopened.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":50_800_000,"y_nm":0,"expected_revision":reopened.revision()})).unwrap();
    assert!(reopened.project().unwrap().symbols().last().unwrap().ordinal > highest);
    let saved = encode_documents(reopened.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}

/// Metadata format 11 requires valid allocation metadata; the legacy single-document
/// reader must still reject component extensions instead of silently adopting them.
#[test]
fn metadata_format_requires_valid_watermark_and_refuses_legacy_smuggling() {
    let mut s = fixture();
    let mut metadata = Metadata::default();
    metadata.attributes.exclude_from_bom = true;
    let original_single = crate::persistence::encode(crate::persistence::diagnostic_snapshot(s.snapshot().unwrap())).unwrap();
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R1","value":"R","metadata":metadata,"expected_revision":s.revision()}))
        .unwrap();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    for value in [None, Some(Value::Null), Some(json!(0)), Some(json!(crate::MAX_OBJECT_ID + 1))] {
        let mut docs = original.clone();
        let mut header: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
        match value {
            Some(value) => header["numeric_id_high_water"] = value,
            None => {
                header.as_object_mut().unwrap().remove("numeric_id_high_water");
            }
        }
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&header).unwrap());
        assert!(decode_documents(&docs).is_err());
    }
    let mut invalid_single: Value = serde_json::from_slice(&original_single).unwrap();
    invalid_single["components"][0]["metadata"] = json!(metadata);
    assert!(crate::persistence::decode(&serde_json::to_vec(&invalid_single).unwrap()).is_err());
}

/// Board exclusion prevents placement, and cannot silently remove an existing board footprint.
#[test]
fn board_exclusion_is_enforced_without_destroying_placements() {
    let mut s = fixture();
    s.apply(crate::board::identity::CREATE_BOARD, &json!({"expected_revision":s.revision()})).unwrap();
    let mut metadata = Metadata::default();
    metadata.attributes.exclude_from_board = true;
    let fields = json!({"symbol":"symbol-2","reference":"R1","value":"R","metadata":metadata,"expected_revision":s.revision()});
    s.apply(SET_SYMBOL_FIELDS, &fields).unwrap();
    let before = s.snapshot().unwrap();
    let placement =
        json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":s.revision()});
    assert!(s.apply(crate::PLACE_FOOTPRINT, &placement).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    s.apply("edit.undo", &Value::Null).unwrap();
    let mut placement = placement;
    placement["expected_revision"] = json!(s.revision());
    s.apply(crate::PLACE_FOOTPRINT, &placement).unwrap();
    let placed = s.snapshot().unwrap();
    let mut fields = fields;
    fields["expected_revision"] = json!(s.revision());
    assert!(s.apply(SET_SYMBOL_FIELDS, &fields).is_err());
    assert!(Arc::ptr_eq(&placed, &s.snapshot().unwrap()));
}

/// Place one library resistor away from the origin, with every field at its default layout.
fn resistor_at_defaults() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":10 * GRID_NM,"y_nm":20 * GRID_NM,"expected_revision":s.revision()})).unwrap();
    s
}

/// The ID of the only placed symbol.
fn first(s: &Session) -> String {
    s.snapshot().map(|project| project.symbols()[0].id()).unwrap_or_default()
}

/// The first symbol's `effective_fields` entry with `id`, from the shared inspection.
fn effective(s: &Session, id: &str) -> Value {
    let inspected = s.inspect_with(crate::board::projection::BoardProjection::default(), true);
    let symbol = &inspected["project"]["schematic"]["symbols"][0];
    symbol["effective_fields"].as_array().and_then(|fields| fields.iter().find(|field| field["id"] == id)).cloned().unwrap_or_else(|| {
        panic!("no effective {id} field; symbol field_layout is {}", symbol["field_layout"]);
    })
}

/// Fields at the library default report where they are drawn: the reference above and the
/// value below the drawing bounds, centered on the symbol, in sheet coordinates.
#[test]
fn inspection_reports_default_reference_and_value_positions() {
    let s = resistor_at_defaults();
    let project = s.snapshot().unwrap();
    let symbol = &project.symbols()[0];
    let [lo, hi] = field_body_bounds(symbol);
    let gap = GRID_NM * 2 / 5;
    let inspected = s.inspect_with(crate::board::projection::BoardProjection::default(), true);
    let shown = &inspected["project"]["schematic"]["symbols"][0];
    assert_eq!(shown["field_layout"], json!({}), "the repro: no authored layout");
    assert_eq!(
        effective(&s, "reference"),
        json!({"id":"reference","text":shown["display_reference"],"x_nm":10 * GRID_NM,"y_nm":20 * GRID_NM + (lo.y_nm - gap).min(-gap),
            "rotation":0,"align":"middle","vertical_align":"bottom","height_nm":1_270_000,"automatic":true})
    );
    assert_eq!(
        effective(&s, "value"),
        json!({"id":"value","text":shown["display_value"],"x_nm":10 * GRID_NM,"y_nm":20 * GRID_NM + hi.y_nm + gap,
            "rotation":0,"align":"middle","vertical_align":"top","height_nm":1_270_000,"automatic":true})
    );
}

/// A quarter-turned, mirrored body keeps both default fields to the right of its turned
/// drawing, left-aligned, the reference above the middle and the value below it.
#[test]
fn inspection_reports_default_fields_beside_a_turned_mirrored_body() {
    let mut s = resistor_at_defaults();
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":first(&s),"rotation":90,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::MIRROR_SYMBOL, &json!({"symbol":first(&s),"axis":"horizontal","expected_revision":s.revision()})).unwrap();
    let project = s.snapshot().unwrap();
    let symbol = &project.symbols()[0];
    assert_eq!((symbol.turns(), symbol.is_mirrored()), (3, true));
    let [lo, hi] = field_body_bounds(symbol);
    let x_nm = 10 * GRID_NM + hi.x_nm + GRID_NM * 2 / 5;
    let middle = 20 * GRID_NM + (lo.y_nm + hi.y_nm) / 2;
    let reference = effective(&s, "reference");
    assert_eq!((&reference["x_nm"], &reference["y_nm"]), (&json!(x_nm), &json!(middle - GRID_NM / 4)));
    assert_eq!((&reference["align"], &reference["vertical_align"]), (&json!("start"), &json!("bottom")));
    let value = effective(&s, "value");
    assert_eq!((&value["x_nm"], &value["y_nm"]), (&json!(x_nm), &json!(middle)));
    assert_eq!((&value["align"], &value["vertical_align"]), (&json!("start"), &json!("top")));
}

/// An authored offset turns and mirrors with the body; the text keeps its own rotation and
/// justification, centered vertically on the anchor. Hidden fields are not drawn or reported.
#[test]
fn inspection_reports_authored_offsets_in_sheet_coordinates() {
    let mut s = resistor_at_defaults();
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":first(&s),"rotation":90,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::MIRROR_SYMBOL, &json!({"symbol":first(&s),"axis":"horizontal","expected_revision":s.revision()})).unwrap();
    let layouts = Layouts::from([
        (
            "reference".into(),
            Layout { offset: Some(Point { x_nm: 2 * GRID_NM, y_nm: -4 * GRID_NM }), rotation: 90, align: TextAlign::End, ..Layout::default() },
        ),
        ("value".into(), Layout { visible: false, ..Layout::default() }),
    ]);
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":first(&s),"field_layout":layouts,"expected_revision":s.revision()})).unwrap();
    let reference = effective(&s, "reference");
    // Mirror the local x, then three counterclockwise quarter turns: (2, -4) -> (-2, -4) -> (4, -2).
    assert_eq!((&reference["x_nm"], &reference["y_nm"]), (&json!(14 * GRID_NM), &json!(18 * GRID_NM)));
    assert_eq!(
        (&reference["rotation"], &reference["align"], &reference["vertical_align"], &reference["automatic"]),
        (&json!(90), &json!("end"), &json!("center"), &json!(false))
    );
    let inspected = s.inspect_with(crate::board::projection::BoardProjection::default(), true);
    let ids = inspected["project"]["schematic"]["symbols"][0]["effective_fields"]
        .as_array()
        .map(|fields| fields.iter().map(|f| f["id"].clone()).collect::<Vec<_>>());
    assert_eq!(ids, Some(vec![json!("reference")]));
}

/// A visible optional field at its default stacks one and a half grid steps below the value.
#[test]
fn inspection_reports_default_optional_fields_below_the_value() {
    let mut s = resistor_at_defaults();
    let mut metadata = Metadata::default();
    metadata.fields.insert("manufacturer".into(), Field { name: "Manufacturer".into(), value: "Example".into() });
    let layouts = Layouts::from([("manufacturer".into(), Layout { show_name: true, ..Layout::default() })]);
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":first(&s),"metadata":metadata,"field_layout":layouts,"expected_revision":s.revision()})).unwrap();
    let value = effective(&s, "value");
    let field = effective(&s, "manufacturer");
    assert_eq!(field["text"], "Manufacturer: Example");
    assert_eq!(field["y_nm"].as_i64(), value["y_nm"].as_i64().map(|y| y + GRID_NM * 3 / 2));
    assert_eq!((&field["x_nm"], &field["vertical_align"]), (&value["x_nm"], &json!("top")));
}

/// Both commands that write component fields tell a client which keys the map takes (#2189).
#[test]
fn field_key_format_is_described_for_both_commands() {
    let params = |id: &str| crate::command(id).unwrap().to_json()["params"]["properties"].clone();
    let (symbol, part) = (params("schematic.set_symbol_fields"), params("part.set_fields"));
    for fields in [&symbol["metadata"]["properties"]["fields"], &part["edits"]["items"]["properties"]["fields"]] {
        let described = fields["description"].as_str().unwrap();
        for (key, _) in STANDARD {
            assert!(described.contains(key), "{key}: {described}");
        }
        assert!(described.contains("non-nil UUID in lowercase"), "{described}");
    }
}
