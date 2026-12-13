use super::*;
use crate::library_graphics::{Fill, Geometry, Graphic};
use crate::{
    PLACE_FOOTPRINT, PLACE_SYMBOL, SET_FOOTPRINT_TRANSFORM, Session,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};

/// Build through public commands with a real, addressed two-layer board.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s
}
/// Place a symbol and return its inspected identity without assuming allocator positions.
fn symbol(s: &mut Session, name: &str) -> String {
    s.apply(PLACE_SYMBOL, &json!({"definition":name,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.project().unwrap().symbols().last().unwrap().id()
}
/// Assign a built-in definition by explicit terminal-to-pad identity and retain its placement ID.
fn assign(s: &mut Session, symbol: &str, definition: &str, mapping: Value) -> String {
    s.apply(PLACE_FOOTPRINT, &json!({"symbol":symbol,"definition":definition,"mapping":mapping,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    s.inspect()["project"]["board"]["footprints"].as_array().unwrap().last().unwrap()["id"].as_str().unwrap().into()
}

/// The native SMD pad anchor must be on the finished land, including its authored stroke.
#[test]
fn native_smd_polygon_contains_its_anchor() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = POLYGON_PAD_FORMAT.into();
    let points = [Point { x_nm: 100, y_nm: -200 }, Point { x_nm: 300, y_nm: -200 }, Point { x_nm: 100, y_nm: 200 }];
    definition.pads[0].shape = PadShape::Polygon { points: points.into(), stroke_nm: 0 };
    definition.pads[0].corner_radius_nm = 0;
    let raw = serde_json::to_vec(&definition).unwrap();
    assert!(read_saved(&raw).is_err());
    assert!(definition.validate().is_err());

    definition.pads[0].shape = PadShape::Polygon { points: points.into(), stroke_nm: 202 };
    let raw = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&raw).unwrap(), definition);

    definition.assembly_label = Some(AssemblyLabel { rotation: Some(90), ..AssemblyLabel::default() });
    assert!(write_saved(&definition).is_err(), "a historical polygon footprint cannot store label settings");
    definition.format = CURRENT_FORMAT.into();
    assert_eq!(*read_saved(&write_saved(&definition).unwrap()).unwrap(), definition);

    definition.graphics.clear();
    definition.artwork.clear();
    definition.pads.truncate(1);
    definition.pads[0].center = Point { x_nm: 10_000, y_nm: 20_000 };
    definition.pads[0].rotation = 0;
    assert_eq!(definition.body_centre(), Point { x_nm: 10_200, y_nm: 20_000 }, "polygon bounds must include the pad's local translation");
}

/// Isolate footprint codec boundaries from the editor and project integration.
#[test]
fn circular_npth_native_codec_is_lazy_and_closed() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    let legacy = write_saved(&definition).unwrap();
    let old_writer = serde_json::to_string_pretty(&definition).unwrap() + "\n";
    assert_eq!(legacy, old_writer.as_bytes());
    let legacy_value: Value = serde_json::from_slice(&legacy).unwrap();
    assert_eq!(legacy_value["format"], "pcbcraft-footprint/1");
    assert!(legacy_value.get("non_plated_holes").is_none());

    definition.non_plated_holes.push(CircularNpth {
        center: Point { x_nm: MAX_OFFSET_NM, y_nm: -MAX_OFFSET_NM },
        diameter_nm: MAX_OFFSET_NM,
        machining: Vec::new(),
    });
    assert_eq!(write_saved(&definition).unwrap_err(), "footprint format does not match its authored hole content");
    definition.format = NPTH_FORMAT.into();
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&bytes).unwrap(), definition);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let invalid_geometry = "invalid circular non-plated hole count, centre or finished diameter";
    for (invalid, expected) in [
        (json!([]), "expected 1–128 non-plated holes"),
        (Value::Null, "expected a sequence"),
        (json!(vec![value["non_plated_holes"][0].clone(); MAX_MECHANICAL_HOLES + 1]), "expected 1–128 non-plated holes"),
        (json!([{"center":{"x_nm":0,"y_nm":0},"diameter_nm":0}]), invalid_geometry),
        (json!([{"center":{"x_nm":0,"y_nm":0},"diameter_nm":MAX_OFFSET_NM + 1}]), invalid_geometry),
        (json!([{"center":{"x_nm":i64::MIN,"y_nm":0},"diameter_nm":1}]), invalid_geometry),
        (json!([{"center":{"x_nm":0,"y_nm":0},"diameter_nm":1,"number":"1"}]), "unknown field `number`"),
    ] {
        let mut changed = value.clone();
        changed["non_plated_holes"] = invalid;
        let error = read_saved(&serde_json::to_vec(&changed).unwrap()).unwrap_err();
        assert!(error.contains(expected), "unexpected error: {error}");
    }
    let mut downgraded = value.clone();
    downgraded["format"] = json!(LEGACY_FORMAT);
    let mut empty = legacy_value;
    empty["format"] = json!(NPTH_FORMAT);
    for invalid in [downgraded, empty] {
        assert_eq!(read_saved(&serde_json::to_vec(&invalid).unwrap()).unwrap_err(), "footprint format does not match its authored hole content");
    }
    definition.non_plated_holes.clear();
    definition.format = LEGACY_FORMAT.into();
    assert_eq!(write_saved(&definition).unwrap(), legacy);
}

/// A square courtyard of half-width `half_nm` claiming the height band from `min_nm` to `max_nm`.
fn banded(purpose: GraphicPurpose, half_nm: i64, min_nm: Option<i64>, max_nm: Option<i64>) -> Artwork {
    let geometry = Geometry::Rectangle { min: Point { x_nm: -half_nm, y_nm: -half_nm }, max: Point { x_nm: half_nm, y_nm: half_nm } };
    let mut artwork = Artwork::new(purpose, Graphic { geometry, stroke_nm: 50_000, fill: Fill::None });
    artwork.height_min_nm = min_nm;
    artwork.height_max_nm = max_nm;
    artwork
}

/// A banded courtyard needs format 22 and survives the codec and the editor.
/// Removing the band keeps format 22 valid (the sole write format) without courtyard metadata.
#[test]
fn courtyard_height_band_round_trips() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    assert_eq!(*read_saved(&write_saved(&definition).unwrap()).unwrap(), definition);
    definition.format = ASSEMBLY_LABEL_FORMAT.into();
    let prior = write_saved(&definition).unwrap();
    assert_eq!(write_saved(&read_saved(&prior).unwrap()).unwrap(), prior);
    definition.artwork.push(banded(GraphicPurpose::Courtyard, 1_000_000, Some(0), Some(1_200_000)));
    let error = write_saved(&definition).unwrap_err();
    assert!(error.contains("courtyard height bands and courtyard requirements require pcbcraft-footprint/22"), "unexpected error: {error}");
    definition.format = CURRENT_FORMAT.into();
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&bytes).unwrap(), definition);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["artwork"][0]["height_min_nm"], 0);
    assert_eq!(value["artwork"][0]["height_max_nm"], 1_200_000);
    assert_eq!(definition.artwork[0].height_band().describe(), "0 to 1.2 mm");
    for old in [LEGACY_FORMAT, ASSEMBLY_LABEL_FORMAT] {
        let mut downgraded = value.clone();
        downgraded["format"] = json!(old);
        assert!(read_saved(&serde_json::to_vec(&downgraded).unwrap()).is_err(), "{old}");
    }

    let edited = crate::authoring::Item::edit_footprint(&definition).unwrap().footprint().unwrap();
    assert_eq!(edited.format, definition.format);
    assert_eq!(edited.artwork, definition.artwork);

    definition.artwork.clear();
    let cleared: Value = serde_json::from_slice(&write_saved(&definition).unwrap()).unwrap();
    assert_eq!(cleared["format"], CURRENT_FORMAT);
    assert!(cleared.get("artwork").is_none());
}

/// A band may be a single height but never inverted, outside the board's height range or on
/// anything but a courtyard; the editor refuses such a band without changing the document.
#[test]
fn courtyard_height_min_above_max_refused() {
    let base = (*basic_components("resistor-0402").unwrap()).clone();
    let mut flat = base.clone();
    flat.artwork.push(banded(GraphicPurpose::Courtyard, 1_000_000, Some(1_000_000), Some(1_000_000)));
    flat.format = CURRENT_FORMAT.into();
    flat.validate().unwrap();
    for (artwork, expected) in [
        (
            banded(GraphicPurpose::Courtyard, 1_000_000, Some(1_000_001), Some(1_000_000)),
            "courtyard minimum height must not exceed its maximum height",
        ),
        (banded(GraphicPurpose::Courtyard, 1_000_000, Some(-1), None), "courtyard heights must be between 0 and 100 mm"),
        (banded(GraphicPurpose::Courtyard, 1_000_000, None, Some(MAX_HEIGHT_NM + 1)), "courtyard heights must be between 0 and 100 mm"),
        (banded(GraphicPurpose::Silkscreen, 1_000_000, Some(0), Some(1_000_000)), "only courtyard graphics may carry a height band"),
    ] {
        let mut definition = base.clone();
        definition.artwork.push(artwork.clone());
        definition.format = CURRENT_FORMAT.into();
        assert_eq!(definition.validate().unwrap_err(), expected);
        let bytes = serde_json::to_vec(&definition).unwrap();
        assert_eq!(read_saved(&bytes).unwrap_err(), expected);

        let mut editor = crate::authoring::Session::new(crate::authoring::Item::edit_footprint(&base).unwrap(), true).unwrap();
        let before = editor.snapshot();
        let insert = crate::authoring::Action::Insert { primitive: crate::authoring::Primitive::Artwork { artwork } };
        assert!(editor.execute(editor.revision(), insert).is_err());
        assert_eq!(editor.snapshot(), before);
    }
}

#[test]
fn courtyard_rectangle_heights_use_courtyard_height_format_and_validate_like_artwork() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    let legacy = write_saved(&definition).unwrap();
    let idx = definition.graphics.iter().position(|g| g.purpose == GraphicPurpose::Courtyard).unwrap();
    assert_eq!(write_saved(&read_saved(&legacy).unwrap()).unwrap(), legacy);
    let legacy_value: Value = serde_json::from_slice(&legacy).unwrap();
    assert!(legacy_value["graphics"][idx].get("height_min_nm").is_none());
    assert!(legacy_value["graphics"][idx].get("height_max_nm").is_none());

    definition.graphics[idx].height_max_nm = Some(1_200_000);
    assert!(write_saved(&definition).unwrap_err().contains("courtyard height bands and courtyard requirements require"));
    definition.format = CURRENT_FORMAT.into();
    let banded = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&banded).unwrap(), definition);
    let mut value: Value = serde_json::from_slice(&banded).unwrap();
    value["format"] = json!(LEGACY_FORMAT);
    assert!(read_saved(&serde_json::to_vec(&value).unwrap()).is_err());
    for (key, invalid, message) in [
        ("purpose", json!("fabrication"), "only courtyard graphics may carry a height band"),
        ("height_min_nm", json!(1_200_001), "courtyard minimum height must not exceed its maximum height"),
        ("height_max_nm", json!(-1), "courtyard heights must be between 0 and 100 mm"),
    ] {
        let mut value: Value = serde_json::from_slice(&banded).unwrap();
        value["graphics"][idx][key] = invalid;
        assert_eq!(read_saved(&serde_json::to_vec(&value).unwrap()).unwrap_err(), message);
    }
}

/// Two stacked outlines keep their own bands through the codec and the editor.
#[test]
fn courtyard_two_bands_round_trip() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.artwork.push(banded(GraphicPurpose::Courtyard, 1_000_000, Some(0), Some(1_000_000)));
    definition.artwork.push(banded(GraphicPurpose::Courtyard, 500_000, Some(1_000_000), Some(5_000_000)));
    definition.format = CURRENT_FORMAT.into();
    let bytes = write_saved(&definition).unwrap();
    let read = read_saved(&bytes).unwrap();
    assert_eq!(*read, definition);
    let bands: Vec<_> = read.artwork.iter().map(|artwork| artwork.height_band().describe()).collect();
    assert_eq!(bands, ["0 to 1 mm", "1 to 5 mm"]);
    let edited = crate::authoring::Item::edit_footprint(&definition).unwrap().footprint().unwrap();
    assert_eq!(edited.artwork, definition.artwork);
}

/// Integral JSON numbers such as `1000000.0` or `1e6` match Draft 2020-12 integer semantics
/// on both courtyard artwork and courtyard rectangles, normalize to canonical integers on
/// re-save, and still refuse fractional, non-numeric, or out-of-range values.
#[test]
fn courtyard_height_integral_json_numbers_normalize_to_canonical_integers() {
    let mut base = (*basic_components("resistor-0402").unwrap()).clone();
    base.format = CURRENT_FORMAT.into();
    base.artwork.push(banded(GraphicPurpose::Courtyard, 1_000_000, Some(1_000_000), Some(2_000_000)));
    let rect_idx = base.graphics.iter().position(|g| g.purpose == GraphicPurpose::Courtyard).unwrap();
    let encoded: Value = serde_json::from_slice(&write_saved(&base).unwrap()).unwrap();

    // Artwork and rectangle accept mathematically integral floats and null, canonicalizing to plain integers.
    let mut value = encoded.clone();
    value["artwork"][0]["height_min_nm"] = serde_json::from_str("1000000.0").unwrap();
    value["artwork"][0]["height_max_nm"] = serde_json::from_str("1e8").unwrap();
    value["graphics"][rect_idx]["height_min_nm"] = serde_json::from_str("-0.0").unwrap();
    value["graphics"][rect_idx]["height_max_nm"] = serde_json::from_str("1e6").unwrap();
    let parsed = read_saved(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(parsed.artwork[0].height_min_nm, Some(1_000_000));
    assert_eq!(parsed.artwork[0].height_max_nm, Some(100_000_000));
    assert_eq!(parsed.graphics[rect_idx].height_min_nm, Some(0));
    assert_eq!(parsed.graphics[rect_idx].height_max_nm, Some(1_000_000));
    let canonical = String::from_utf8(write_saved(&parsed).unwrap()).unwrap();
    assert!(canonical.contains("\"height_min_nm\": 1000000") || canonical.contains("\"height_min_nm\":1000000"), "{canonical}");
    assert!(!canonical.contains("1000000.0") && !canonical.contains("1e6") && !canonical.contains("1e8"), "{canonical}");

    // Null clears optional bounds cleanly for form/editor round-trips.
    let mut cleared = encoded.clone();
    cleared["courtyard_required"] = json!(true);
    cleared["artwork"][0]["height_min_nm"] = Value::Null;
    cleared["artwork"][0]["height_max_nm"] = Value::Null;
    let parsed_cleared = read_saved(&serde_json::to_vec(&cleared).unwrap()).unwrap();
    assert_eq!(parsed_cleared.artwork[0].height_min_nm, None);
    assert_eq!(parsed_cleared.artwork[0].height_max_nm, None);

    // Historical footprint formats must reject explicit null height keys on both graphics and
    // artwork, because earlier readers rejected those unknown fields.
    let historical_v1: Value = serde_json::from_str(include_str!("../../../../../libraries/basic-components/footprints/resistor-0402.json")).unwrap();
    assert_eq!(historical_v1["format"], LEGACY_FORMAT);
    let v1_rect = historical_v1["graphics"].as_array().unwrap().iter().position(|g| g["purpose"] == "courtyard").unwrap();
    for format in [LEGACY_FORMAT, ASSEMBLY_LABEL_FORMAT] {
        for field in ["height_min_nm", "height_max_nm"] {
            let mut with_rect_null = historical_v1.clone();
            with_rect_null["format"] = json!(format);
            with_rect_null["graphics"][v1_rect][field] = Value::Null;
            let err = read_saved(&serde_json::to_vec(&with_rect_null).unwrap()).unwrap_err();
            assert!(err.contains(CURRENT_FORMAT), "{format} graphics.{field}: {err}");

            let mut with_artwork_null = historical_v1.clone();
            with_artwork_null["format"] = json!(format);
            with_artwork_null["artwork"] = json!([banded(GraphicPurpose::Courtyard, 1_000_000, None, None)]);
            with_artwork_null["artwork"][0][field] = Value::Null;
            let err = read_saved(&serde_json::to_vec(&with_artwork_null).unwrap()).unwrap_err();
            assert!(err.contains(CURRENT_FORMAT), "{format} artwork.{field}: {err}");
        }
    }

    // Historical editable library item drafts also reject explicit null height keys, while
    // format-13 footprint drafts retain null-clearing behavior.
    let mut item_base = crate::authoring::Item::edit_footprint(&basic_components("resistor-0402").unwrap()).unwrap();
    let item_v1: Value = serde_json::from_slice(&item_base.encode().unwrap()).unwrap();
    let outline_key =
        item_v1["objects"].as_object().unwrap().iter().find_map(|(key, value)| (value["type"] == "outline").then(|| key.clone())).unwrap();
    for field in ["height_min_nm", "height_max_nm"] {
        let mut legacy_item = item_v1.clone();
        legacy_item["objects"][&outline_key]["graphic"][field] = Value::Null;
        assert!(crate::authoring::Item::decode(&serde_json::to_vec(&legacy_item).unwrap()).is_err(), "legacy item {field}: null must fail");
    }
    item_base.courtyard_required = true;
    item_base.refresh_footprint_format();
    let mut v13_item: Value = serde_json::from_slice(&item_base.encode().unwrap()).unwrap();
    v13_item["objects"][&outline_key]["graphic"]["height_min_nm"] = Value::Null;
    v13_item["objects"][&outline_key]["graphic"]["height_max_nm"] = Value::Null;
    let decoded_v13 = crate::authoring::Item::decode(&serde_json::to_vec(&v13_item).unwrap()).unwrap();
    assert!(decoded_v13.courtyard_required);

    // Fractional, non-numeric, and out-of-range float inputs are refused on both artwork and rectangles.
    for target in ["artwork", "graphics"] {
        for (raw, expected_range) in
            [("1000000.5", false), ("\"1000000\"", false), ("true", false), ("-1.0", true), ("100000001.0", true), ("1e20", true)]
        {
            let mut bad = encoded.clone();
            let slot = if target == "artwork" { &mut bad["artwork"][0] } else { &mut bad["graphics"][rect_idx] };
            slot["height_min_nm"] = serde_json::from_str(raw).unwrap();
            slot["height_max_nm"] = Value::Null;
            let err = read_saved(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
            if expected_range {
                assert!(err.contains("courtyard heights must be between 0 and 100 mm"), "{target} {raw}: {err}");
            }
        }
    }
}

/// Transforming courtyard artwork preserves its purpose and height band without cloning geometry.
#[test]
fn artwork_transform_preserves_height_band() {
    let artwork = banded(GraphicPurpose::Courtyard, 1_000_000, Some(250_000), Some(3_500_000));
    let primitive = crate::authoring::Primitive::Artwork { artwork };
    let transform = crate::library_graphics::Transform {
        pivot: Point { x_nm: 0, y_nm: 0 },
        offset: Point { x_nm: 500_000, y_nm: -250_000 },
        quarter_turns: 1,
        mirror_x: false,
        mirror_y: false,
    };
    let crate::authoring::Primitive::Artwork { artwork: moved } = primitive.transformed(transform).unwrap() else {
        panic!("expected artwork");
    };
    assert_eq!(moved.purpose, GraphicPurpose::Courtyard);
    assert_eq!(moved.height_min_nm, Some(250_000));
    assert_eq!(moved.height_max_nm, Some(3_500_000));
    let Geometry::Rectangle { min, max } = moved.graphic.geometry else {
        panic!("expected rectangle geometry");
    };
    assert_eq!(min, Point { x_nm: -500_000, y_nm: -1_250_000 });
    assert_eq!(max, Point { x_nm: 1_500_000, y_nm: 750_000 });
}

/// The library check reports a footprint that requires a courtyard and draws none, and no
/// other footprint.
#[test]
fn missing_courtyard_reported() {
    let base: Value = serde_json::from_str(include_str!("../../../../../libraries/basic-components/footprints/resistor-0402.json")).unwrap();
    let footprint = |id: &str, required: bool, courtyard: bool| {
        let mut value = base.clone();
        value["library"] = json!("yards");
        value["id"] = json!(id);
        if !courtyard {
            value["graphics"].as_array_mut().unwrap().retain(|graphic| graphic["purpose"] != "courtyard");
        }
        if required {
            value["courtyard_required"] = json!(true);
            value["format"] = json!(CURRENT_FORMAT);
        }
        (format!("footprints/{id}.json"), serde_json::to_string_pretty(&value).unwrap())
    };
    let documents: crate::library::sources::Documents = [
        ("library.json".to_owned(), r#"{"format":"pcbcraft-library/1","id":"yards","name":"Courtyards","license":"MIT OR Apache-2.0"}"#.to_owned()),
        footprint("required-bare", true, false),
        footprint("required-drawn", true, true),
        footprint("optional-bare", false, false),
        {
            let (_, text) = footprint("required-padless", true, false);
            let mut value: Value = serde_json::from_str(&text).unwrap();
            value["pads"] = json!([]);
            value["non_plated_holes"] = json!([{"center":{"x_nm":0,"y_nm":0},"diameter_nm":1_000_000}]);
            ("footprints/required-padless.json".to_owned(), serde_json::to_string_pretty(&value).unwrap())
        },
    ]
    .into_iter()
    .collect();
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let loaded = session.execute(crate::library::sources::LOAD, &json!({"source":"yards","documents":documents})).unwrap();
    let source = loaded.as_array().unwrap().iter().find(|source| source["source"] == "yards").unwrap();
    assert_eq!(source["problems"], json!(["footprints/required-bare.json: footprint required-bare requires a courtyard but has none"]));

    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.courtyard_required = true;
    definition.graphics.retain(|graphic| graphic.purpose != GraphicPurpose::Courtyard);
    definition.artwork.retain(|artwork| artwork.purpose != GraphicPurpose::Courtyard);
    assert!(definition.missing_courtyard().is_some());
    definition.pads.clear();
    assert_eq!(definition.missing_courtyard(), None, "a footprint without pads needs no courtyard");
}

/// Bands conflict only when they share a positive thickness: flat bands and bands that only
/// touch never do, whichever side they are on.
#[test]
fn height_band_meets_needs_positive_thickness() {
    let band = |min_nm: i64, max_nm: Option<i64>| HeightBand { min_nm, max_nm };
    let mm = 1_000_000;
    for (a, b, meets) in [
        (band(mm, Some(mm)), band(0, Some(5 * mm)), false),
        (band(0, Some(0)), HeightBand::default(), false),
        (band(0, Some(mm)), band(mm, Some(5 * mm)), false),
        (band(0, Some(2 * mm)), band(mm, Some(5 * mm)), true),
        (HeightBand::default(), HeightBand::default(), true),
        (band(2 * mm, None), band(0, Some(3 * mm)), true),
        (band(3 * mm, None), band(0, Some(3 * mm)), false),
    ] {
        assert_eq!(a.meets(b), meets, "{a:?} and {b:?}");
        assert_eq!(b.meets(a), meets, "{b:?} and {a:?}");
    }
}

/// The editor sets, keeps and clears the requirement and a symbol refuses it.
/// Clearing the flag keeps the current format and advances the authored revision.
#[test]
fn courtyard_requirement_set_kept_and_cleared_by_the_editor() {
    use crate::authoring::{Action, Item, Kind, Session as Editor};
    let metadata = |item: &Item, courtyard_required| Action::Metadata {
        name: item.name.clone(),
        license: item.license.clone(),
        source: item.source.clone(),
        reference_prefix: item.reference_prefix.clone(),
        default_value: item.default_value.clone(),
        symbol_settings: None,
        footprint_reference: None,
        courtyard_required,
        assembly_label: None,
    };
    let original = basic_components("resistor-0402").unwrap();
    let mut editor = Editor::new(Item::edit_footprint(&original).unwrap(), true).unwrap();
    let baseline = editor.snapshot().footprint().unwrap();
    assert_eq!(baseline.format, CURRENT_FORMAT);
    editor.execute(editor.revision(), metadata(&editor.snapshot(), Some(true))).unwrap();
    let required = editor.snapshot().footprint().unwrap();
    assert!(required.courtyard_required);
    assert_eq!(required.format, CURRENT_FORMAT);
    let bytes = write_saved(&required).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["courtyard_required"], true);
    assert_eq!(*read_saved(&bytes).unwrap(), required);
    let reopened = Item::edit_footprint(&required).unwrap();
    assert!(reopened.courtyard_required);
    assert_eq!(reopened.footprint().unwrap(), required);

    editor.execute(editor.revision(), metadata(&editor.snapshot(), None)).unwrap();
    assert!(editor.snapshot().courtyard_required, "an absent setting leaves the requirement alone");
    editor.execute(editor.revision(), metadata(&editor.snapshot(), Some(false))).unwrap();
    let mut cleared = editor.snapshot().footprint().unwrap();
    assert!(!cleared.courtyard_required);
    assert_eq!(cleared.format, CURRENT_FORMAT);
    assert!(cleared.revision > required.revision);
    let saved: Value = serde_json::from_slice(&write_saved(&cleared).unwrap()).unwrap();
    assert!(saved.get("courtyard_required").is_none());
    cleared.revision = baseline.revision;
    assert_eq!(write_saved(&cleared).unwrap(), write_saved(&baseline).unwrap());

    let mut symbol = Editor::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let before = symbol.snapshot();
    let refused = symbol.execute(symbol.revision(), metadata(&before, Some(true))).unwrap_err();
    assert_eq!(refused, "A courtyard requirement needs a footprint document.");
    assert_eq!(symbol.snapshot(), before);
    let mut item = (*before).clone();
    item.courtyard_required = true;
    assert!(item.validate().is_err(), "a symbol document cannot carry the requirement");
}

/// Absence is the only encoding for `courtyard_required: false`: every published footprint
/// format and editable library-item draft rejects explicit `false` or `null`, and formats
/// before format 22 (and drafts before format 13) also reject `true`.
#[test]
fn courtyard_required_false_is_rejected_across_formats_and_drafts() {
    use crate::authoring::{Item, Kind};
    use crate::board::padstack::{LandGeometry, LayerFeature, PadStack};

    let smd = (*basic_components("resistor-0402").unwrap()).clone();
    let mut format_1 = smd.clone();
    format_1.format = LEGACY_FORMAT.into();
    let mut format_4 = smd.clone();
    format_4.format = NPTH_FORMAT.into();
    format_4.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 3_000_000 }, diameter_nm: 1_000_000, machining: Vec::new() });
    let mut format_5 = smd.clone();
    format_5.format = SLOT_FORMAT.into();
    let pad = &mut format_5.pads[0];
    pad.center = Point { x_nm: -3_000_000, y_nm: 0 };
    pad.width_nm = 800_000;
    pad.height_nm = 500_000;
    pad.shape = PadShape::Oval;
    pad.corner_radius_nm = 0;
    pad.copper = CopperBinding::AllCopper;
    pad.drill_nm = None;
    pad.plated_slot = Some(crate::board::slot::PlatedSlot::new(200_000, 400_000, 0).unwrap());
    let mut format_6 = smd.clone();
    format_6.format = MIXED_HOLES_FORMAT.into();
    let mut format_7 = smd.clone();
    format_7.format = ORIENTATION_FORMAT.into();
    let header = (*basic_components("header-1x02-254").unwrap()).clone();
    let mut format_8 = header.clone();
    format_8.format = PADSTACK_FORMAT.into();
    let land = format_8.pads[1].land();
    format_8.pads[1].opposite_copper = Some(LandGeometry { width_nm: land.width_nm + 30_000, height_nm: land.height_nm + 30_000, ..land });
    let mut format_9 = header;
    format_9.format = LAYER_PADSTACK_FORMAT.into();
    format_9.pads[1].pad_stack = Some(Box::new(PadStack { mounting_mask: Some(LayerFeature::Omitted), ..PadStack::default() }));
    let mut format_21 = smd.clone();
    format_21.format = ASSEMBLY_LABEL_FORMAT.into();
    let mut format_22 = smd;
    format_22.format = CURRENT_FORMAT.into();
    format_22.artwork.push(banded(GraphicPurpose::Courtyard, 4_000_000, Some(0), Some(2_000_000)));

    for (label, definition, accepts_true) in [
        ("v1", &format_1, false),
        ("v4", &format_4, false),
        ("v5", &format_5, false),
        ("v6", &format_6, false),
        ("v7", &format_7, false),
        ("v8", &format_8, false),
        ("v9", &format_9, false),
        ("v21", &format_21, false),
        ("v22", &format_22, true),
    ] {
        let base: Value = serde_json::from_slice(&write_saved(definition).unwrap()).unwrap();
        assert!(read_saved(&serde_json::to_vec(&base).unwrap()).is_ok(), "{label} baseline should decode");
        for (bad_label, bad_value) in [("false", json!(false)), ("null", json!(null))] {
            let mut mutated = base.clone();
            mutated["courtyard_required"] = bad_value;
            assert!(read_saved(&serde_json::to_vec(&mutated).unwrap()).is_err(), "{label} must reject courtyard_required={bad_label}");
        }
        let mut with_true = base;
        with_true["courtyard_required"] = json!(true);
        assert_eq!(read_saved(&serde_json::to_vec(&with_true).unwrap()).is_ok(), accepts_true, "{label} courtyard_required=true");
    }

    let draft_1 = Item::edit_footprint(&format_1).unwrap();
    let draft_3 = Item::edit_footprint(&format_4).unwrap();
    let draft_4 = Item::edit_footprint(&format_5).unwrap();
    let draft_9 = Item::edit_footprint(&format_9).unwrap();
    let draft_13 = Item::edit_footprint(&format_22).unwrap();
    let symbol_draft = Item::new(Kind::Symbol).unwrap();

    for (label, draft, accepts_true) in [
        ("item/1", &draft_1, false),
        ("item/3", &draft_3, false),
        ("item/4", &draft_4, false),
        ("item/9", &draft_9, false),
        ("item/13", &draft_13, true),
        ("symbol", &symbol_draft, false),
    ] {
        let base = serde_json::to_value(draft).unwrap();
        assert!(Item::decode(&serde_json::to_vec(&base).unwrap()).is_ok(), "{label} baseline should decode");
        for (bad_label, bad_value) in [("false", json!(false)), ("null", json!(null))] {
            let mut mutated = base.clone();
            mutated["courtyard_required"] = bad_value;
            assert!(Item::decode(&serde_json::to_vec(&mutated).unwrap()).is_err(), "{label} must reject courtyard_required={bad_label}");
        }
        let mut with_true = base;
        with_true["courtyard_required"] = json!(true);
        assert_eq!(Item::decode(&serde_json::to_vec(&with_true).unwrap()).is_ok(), accepts_true, "{label} courtyard_required=true");
    }
}

/// The newest format also carries plated slots and round non-plated holes beside a band, and
/// such a footprint still counts as slotted.
#[test]
fn courtyard_band_with_slot_and_npth_round_trips() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    let pad = &mut definition.pads[0];
    pad.center = Point { x_nm: -3_000_000, y_nm: 0 };
    pad.width_nm = 800_000;
    pad.height_nm = 500_000;
    pad.shape = PadShape::Oval;
    pad.corner_radius_nm = 0;
    pad.copper = CopperBinding::AllCopper;
    pad.drill_nm = None;
    pad.plated_slot = Some(crate::board::slot::PlatedSlot::new(200_000, 400_000, 0).unwrap());
    definition.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 3_000_000 }, diameter_nm: 1_000_000, machining: Vec::new() });
    definition.format = CURRENT_FORMAT.into();
    definition.artwork.push(banded(GraphicPurpose::Courtyard, 4_000_000, Some(0), Some(2_000_000)));
    let bytes = write_saved(&definition).unwrap();
    let read = read_saved(&bytes).unwrap();
    assert_eq!(*read, definition);
    assert!(read.has_plated_slots());
    assert_eq!(read.non_plated_holes.len(), 1);
    let mut downgraded: Value = serde_json::from_slice(&bytes).unwrap();
    downgraded["format"] = json!("pcbcraft-footprint/5");
    assert!(read_saved(&serde_json::to_vec(&downgraded).unwrap()).is_err());
}

/// Editable footprint drafts use `pcbcraft-library-item/13` only while they record a courtyard
/// height band or requirement. Drafts without them keep `/1`, `/3` or `/4` and their bytes,
/// and height content under an older envelope label is refused on decode, as an older
/// reader refuses the unknown fields.
#[test]
fn courtyard_height_drafts_take_their_own_library_item_format() {
    use crate::authoring::{Action, Item, Kind, Primitive, Session as Editor};
    const REFUSED: &str = "Invalid or oversized native library item.";
    let format_of = |item: &Item| serde_json::from_slice::<Value>(&item.encode().unwrap()).unwrap()["format"].clone();
    let relabel_refused = |item: &Item, labels: &[&str]| {
        let value = serde_json::to_value(item).unwrap();
        for label in labels {
            let mut relabelled = value.clone();
            relabelled["format"] = json!(label);
            assert_eq!(Item::decode(&serde_json::to_vec(&relabelled).unwrap()).unwrap_err(), REFUSED, "{label}");
        }
    };
    // Revision counters advance with every edit; everything else must return to the old bytes.
    let content = |item: &Item| {
        let mut value: Value = serde_json::from_slice(&item.encode().unwrap()).unwrap();
        value.as_object_mut().unwrap().retain(|key, _| key != "revision" && key != "allocation");
        value
    };
    let metadata = |item: &Item, courtyard_required| Action::Metadata {
        name: item.name.clone(),
        license: item.license.clone(),
        source: item.source.clone(),
        reference_prefix: item.reference_prefix.clone(),
        default_value: item.default_value.clone(),
        symbol_settings: None,
        footprint_reference: None,
        courtyard_required,
        assembly_label: None,
    };

    let original = basic_components("resistor-0402").unwrap();
    let mut editor = Editor::new(Item::edit_footprint(&original).unwrap(), true).unwrap();
    let plain = editor.snapshot();
    assert_eq!(format_of(&plain), "pcbcraft-library-item/1");
    let encoded_plain = String::from_utf8(plain.encode().unwrap()).unwrap();
    assert!(!encoded_plain.contains("height_min_nm") && !encoded_plain.contains("height_max_nm"));
    assert!(!encoded_plain.contains("courtyard_required"));
    relabel_refused(&plain, &["pcbcraft-library-item/12", "pcbcraft-library-item/13"]);

    // A band on the existing courtyard rectangle needs the new envelope, and clearing it
    // returns the draft to its old format and bytes.
    let (rect_id, rect) = plain
        .objects
        .iter()
        .find_map(|(id, primitive)| match primitive {
            Primitive::Outline { graphic } if graphic.purpose == GraphicPurpose::Courtyard => Some((*id, graphic.clone())),
            _ => None,
        })
        .unwrap();
    let mut raised = rect.clone();
    raised.height_min_nm = Some(200_000);
    raised.height_max_nm = Some(800_000);
    editor.execute(editor.revision(), Action::Replace { object: rect_id, primitive: Primitive::Outline { graphic: raised } }).unwrap();
    let banded_draft = editor.snapshot();
    assert_eq!(format_of(&banded_draft), "pcbcraft-library-item/13");
    assert_eq!(Item::decode(&banded_draft.encode().unwrap()).unwrap(), *banded_draft);
    relabel_refused(&banded_draft, &["pcbcraft-library-item/1", "pcbcraft-library-item/3", "pcbcraft-library-item/4"]);
    editor.execute(editor.revision(), Action::Replace { object: rect_id, primitive: Primitive::Outline { graphic: rect } }).unwrap();
    assert_eq!(format_of(&editor.snapshot()), "pcbcraft-library-item/1");
    assert_eq!(content(&editor.snapshot()), content(&plain));

    // The requirement flag alone selects the same envelope, and clearing it restores the old one.
    editor.execute(editor.revision(), metadata(&editor.snapshot(), Some(true))).unwrap();
    let required = editor.snapshot();
    assert_eq!(format_of(&required), "pcbcraft-library-item/13");
    assert_eq!(serde_json::to_value(required.as_ref()).unwrap()["courtyard_required"], true);
    assert_eq!(Item::decode(&required.encode().unwrap()).unwrap(), *required);
    relabel_refused(&required, &["pcbcraft-library-item/1"]);
    editor.execute(editor.revision(), metadata(&editor.snapshot(), Some(false))).unwrap();
    assert_eq!(content(&editor.snapshot()), content(&plain));

    // Holes and slots keep their envelopes until a band appears; the new envelope carries them
    // all, and removing the band falls back to the hole format.
    let mut holes = (*original).clone();
    holes.format = CURRENT_FORMAT.into();
    holes.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 3_000_000 }, diameter_nm: 1_000_000, machining: Vec::new() });
    let mut slotted = holes.clone();
    let pad = &mut slotted.pads[0];
    pad.center = Point { x_nm: -3_000_000, y_nm: 0 };
    pad.width_nm = 800_000;
    pad.height_nm = 500_000;
    pad.shape = PadShape::Oval;
    pad.corner_radius_nm = 0;
    pad.copper = CopperBinding::AllCopper;
    pad.drill_nm = None;
    pad.plated_slot = Some(crate::board::slot::PlatedSlot::new(200_000, 400_000, 0).unwrap());
    for (definition, hole_format) in [(holes, "pcbcraft-library-item/3"), (slotted, "pcbcraft-library-item/4")] {
        let mut editor = Editor::new(Item::edit_footprint(&definition).unwrap(), true).unwrap();
        let before = editor.snapshot();
        assert_eq!(format_of(&before), hole_format);
        let artwork = banded(GraphicPurpose::Courtyard, 4_000_000, Some(0), Some(2_000_000));
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).unwrap();
        let with_band = editor.snapshot();
        assert_eq!(format_of(&with_band), "pcbcraft-library-item/13");
        assert_eq!(Item::decode(&with_band.encode().unwrap()).unwrap(), *with_band);
        assert_eq!(with_band.footprint().unwrap().has_plated_slots(), definition.has_plated_slots());
        relabel_refused(&with_band, &[hole_format]);
        let added = *with_band.objects.keys().find(|id| !before.objects.contains_key(*id)).unwrap();
        editor.execute(editor.revision(), Action::Delete { objects: vec![added] }).unwrap();
        assert_eq!(content(&editor.snapshot()), content(&before));
    }

    // Symbols never use the footprint height envelope.
    let mut symbol = serde_json::to_value(Item::new(Kind::Symbol).unwrap()).unwrap();
    symbol["format"] = json!("pcbcraft-library-item/13");
    assert_eq!(Item::decode(&serde_json::to_vec(&symbol).unwrap()).unwrap_err(), REFUSED);
}

/// Formats 21 and 22 round-trip with and without assembly label settings, accept every earlier
/// hole feature, and refuse malformed settings or settings in an earlier format. Existing
/// footprints keep their format and bytes.
#[test]
fn assembly_label_native_codec_round_trips_format_21() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    let legacy = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&legacy).unwrap(), definition, "an existing format still reads");
    assert_eq!(write_saved(&read_saved(&legacy).unwrap()).unwrap(), legacy, "and re-saves unchanged");
    assert!(!String::from_utf8(legacy.clone()).unwrap().contains("assembly_label"));

    definition.format = ASSEMBLY_LABEL_FORMAT.into();
    let bare = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&bare).unwrap(), definition, "format 21 without settings round-trips");
    let value: Value = serde_json::from_slice(&bare).unwrap();
    assert!(value.get("assembly_label").is_none(), "omitted settings are not written");

    let size = crate::board::reference::Size { height_nm: 800_000, stroke_width_nm: 120_000 };
    let label = AssemblyLabel { position: Some(Point { x_nm: 300_000, y_nm: -200_000 }), rotation: Some(90), size: Some(size) };
    definition.assembly_label = Some(label);
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&bytes).unwrap(), definition, "format 21 with settings round-trips");
    let mut v22 = definition.clone();
    v22.format = CURRENT_FORMAT.into();
    assert_eq!(*read_saved(&write_saved(&v22).unwrap()).unwrap(), v22, "format 22 with settings round-trips");
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        value["assembly_label"],
        json!({"position":{"x_nm":300_000,"y_nm":-200_000},"rotation":90,"size":{"height_nm":800_000,"stroke_width_nm":120_000}})
    );
    definition.assembly_label = Some(AssemblyLabel { rotation: Some(45), ..AssemblyLabel::default() });
    let value_rotation_only: Value = serde_json::from_slice(&write_saved(&definition).unwrap()).unwrap();
    assert_eq!(value_rotation_only["assembly_label"], json!({"rotation":45}), "each setting is optional");

    let size_error = "stroke width at most half the height";
    for (invalid, expected) in [
        (Value::Null, "invalid type: null"),
        (json!({}), "Omit empty assembly label settings"),
        (json!({"rotation":360}), "0 through 359 degrees"),
        (json!({"rotation":null}), "invalid type: null"),
        (json!({"position":{"x_nm":i64::MAX,"y_nm":0}}), "reference offset limit"),
        (json!({"size":{"height_nm":0,"stroke_width_nm":0}}), size_error),
        (json!({"size":{"height_nm":10_000_001,"stroke_width_nm":1}}), size_error),
        (json!({"size":{"height_nm":800_000,"stroke_width_nm":400_001}}), size_error),
        (json!({"text":"R1"}), "unknown field `text`"),
        (json!([{"x_nm":0,"y_nm":0}, 90]), "expected an object"),
        (json!({"size":[800_000, 120_000]}), "expected an object"),
        (json!({"position":[0, 0]}), "expected an object"),
    ] {
        let mut changed = value.clone();
        changed["assembly_label"] = invalid;
        let error = read_saved(&serde_json::to_vec(&changed).unwrap()).unwrap_err();
        assert!(error.contains(expected), "unexpected error: {error}");
    }
    let mut mixed = (*basic_components("resistor-0402").unwrap()).clone();
    mixed.format = MIXED_HOLES_FORMAT.into();
    mixed.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 2_000_000 }, diameter_nm: 1_000_000, machining: Vec::new() });
    let saved_mixed = write_saved(&mixed).unwrap();
    let read_mixed = read_saved(&saved_mixed).unwrap();
    assert_eq!(*read_mixed, mixed);
    assert_eq!(write_saved(&read_mixed).unwrap(), saved_mixed);

    for format in [
        LEGACY_FORMAT,
        NPTH_FORMAT,
        SLOT_FORMAT,
        MIXED_HOLES_FORMAT,
        ORIENTATION_FORMAT,
        PADSTACK_FORMAT,
        LAYER_PADSTACK_FORMAT,
        POLYGON_PAD_FORMAT,
        USER_ARTWORK_FORMAT,
        WINDOWED_PASTE_FORMAT,
    ] {
        let mut downgraded = value.clone();
        downgraded["format"] = json!(format);
        assert_eq!(
            read_saved(&serde_json::to_vec(&downgraded).unwrap()).unwrap_err(),
            "assembly label settings require footprint format 21 or 22",
            "{format}"
        );
    }
    let mut unknown = value;
    unknown["format"] = json!("pcbcraft-footprint/2");
    assert_eq!(read_saved(&serde_json::to_vec(&unknown).unwrap()).unwrap_err(), "unsupported footprint format pcbcraft-footprint/2");
    definition.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 2_000_000 }, diameter_nm: 1_000_000, machining: Vec::new() });
    assert_eq!(*read_saved(&write_saved(&definition).unwrap()).unwrap(), definition, "format 21 also carries holes");
    definition.pads[0].pad_stack = Some(Box::new(crate::board::padstack::PadStack {
        mounting_mask: Some(crate::board::padstack::LayerFeature::Omitted),
        ..crate::board::padstack::PadStack::default()
    }));
    assert_eq!(*read_saved(&write_saved(&definition).unwrap()).unwrap(), definition, "format 21 also carries per-layer pad stacks");
}

/// The current format also carries separate paste openings, which format 15 requires and the
/// other historical formats refuse, and it keeps them beside assembly label settings.
#[test]
fn current_format_carries_windowed_paste_openings() {
    use crate::board::padstack::{LandGeometry, OffsetLand, PadStack};
    let window = |x_nm, y_nm| OffsetLand {
        geometry: LandGeometry { width_nm: 200_000, height_nm: 200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
        offset: Point { x_nm, y_nm },
    };
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = CURRENT_FORMAT.into();
    definition.pads[0].pad_stack = Some(Box::new(PadStack {
        mounting_paste_openings: [(-130_000, -130_000), (130_000, -130_000), (-130_000, 130_000), (130_000, 130_000)]
            .map(|(x, y)| window(x, y))
            .into(),
        ..PadStack::default()
    }));
    definition.assembly_label = Some(AssemblyLabel { rotation: Some(90), ..AssemblyLabel::default() });
    definition.validate().unwrap();
    let bytes = write_saved(&definition).unwrap();
    let reopened = read_saved(&bytes).unwrap();
    assert_eq!(*reopened, definition);
    assert_eq!(write_saved(&reopened).unwrap(), bytes);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["format"], CURRENT_FORMAT);
    assert_eq!(value["pads"][0]["pad_stack"]["mounting_paste_openings"].as_array().unwrap().len(), 4);
    assert_eq!(value["assembly_label"], json!({"rotation": 90}));

    let mut historical = value;
    historical.as_object_mut().unwrap().remove("assembly_label");
    historical["format"] = json!(WINDOWED_PASTE_FORMAT);
    read_saved(&serde_json::to_vec(&historical).unwrap()).unwrap();
    historical["format"] = json!(USER_ARTWORK_FORMAT);
    let error = read_saved(&serde_json::to_vec(&historical).unwrap()).unwrap_err();
    assert!(error.contains("separate paste openings require"), "unexpected error: {error}");
}

/// The current format also carries the format 14 records, which a format 14 file keeps without
/// label settings. The body centre counts fabrication-layer shapes, and non-plated slots when the
/// footprint has no body or pads.
#[test]
fn current_format_carries_format_14_records_and_bounds_their_body() {
    use crate::{
        board::{
            slot::MechanicalSlot,
            user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = CURRENT_FORMAT.into();
    definition.graphics.clear();
    definition.artwork.clear();
    definition.silkscreen.clear();
    definition.pads.clear();
    definition.mechanical_slots.push(MechanicalSlot {
        center: point(2_000_000, 1_000_000),
        width_nm: 1_000_000,
        length_nm: 3_000_000,
        rotation_mdeg: 0,
        mounting_mask: false,
        opposite_mask: false,
    });
    assert_eq!(definition.body_centre(), point(2_000_000, 1_000_000), "a slot-only footprint centres on its slot");
    definition.assembly_label = Some(AssemblyLabel { rotation: Some(90), ..AssemblyLabel::default() });
    let saved = write_saved(&definition).unwrap();
    assert_eq!(*read_saved(&saved).unwrap(), definition, "format 21 carries a slot and label settings");

    definition.format = USER_ARTWORK_FORMAT.into();
    assert_eq!(write_saved(&definition).unwrap_err(), "assembly label settings require footprint format 21 or 22");
    definition.assembly_label = None;
    assert_eq!(*read_saved(&write_saved(&definition).unwrap()).unwrap(), definition, "format 14 still reads without label settings");
    definition.format = ORIENTATION_FORMAT.into();
    assert!(write_saved(&definition).unwrap_err().contains("require pcbcraft-footprint/14, pcbcraft-footprint/21 or pcbcraft-footprint/22"));

    definition.format = CURRENT_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Opposite },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: point(-6_000_000, -2_000_000), max: point(-2_000_000, 4_000_000) },
            stroke_nm: 100_000,
            fill: Fill::None,
        },
    });
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::User { id: "guide".into() },
        shape: Graphic { geometry: Geometry::Line { from: point(50_000_000, 0), to: point(60_000_000, 0) }, stroke_nm: 100_000, fill: Fill::None },
    });
    assert_eq!(definition.body_centre(), point(-4_000_000, 1_000_000), "fabrication shapes bound the body; user-layer guides do not");
}

/// Omitted settings put the label on the body centre: the middle of the fabrication outline, or
/// of the pads and holes when there is no outline, unrotated and at the default size. Explicit
/// settings place, rotate and size the designator lettering about its own centre.
#[test]
fn omitted_assembly_label_settings_resolve_to_the_body_centre() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = CURRENT_FORMAT.into();
    definition.graphics.clear();
    definition.artwork.clear();
    let pads_only = definition.body_centre();
    let (left, right) = (
        definition.pads.iter().map(|pad| pad.center.x_nm - pad.width_nm / 2).min().unwrap(),
        definition.pads.iter().map(|pad| pad.center.x_nm + pad.width_nm / 2).max().unwrap(),
    );
    assert!((pads_only.x_nm - (left + (right - left) / 2)).abs() <= 1);
    let body = GraphicRect {
        purpose: GraphicPurpose::Fabrication,
        center: Point { x_nm: 2_000_000, y_nm: -1_000_000 },
        width_nm: 1_000_000,
        height_nm: 600_000,
        rotation: 0,
        height_min_nm: None,
        height_max_nm: None,
    };
    definition.graphics.push(body.clone());
    definition.graphics.push(GraphicRect { purpose: GraphicPurpose::Courtyard, center: Point { x_nm: -9_000_000, y_nm: 0 }, ..body });
    assert_eq!(definition.body_centre(), Point { x_nm: 2_000_000, y_nm: -1_000_000 }, "only the fabrication body counts");
    let resolved = definition.assembly_label();
    assert_eq!(
        resolved,
        ResolvedAssemblyLabel { position: Point { x_nm: 2_000_000, y_nm: -1_000_000 }, rotation: 0, size: AssemblyLabel::DEFAULT_SIZE }
    );

    let bounds = |paths: &[Vec<Point>]| {
        let xs = || paths.iter().flatten().map(|p| p.x_nm);
        let ys = || paths.iter().flatten().map(|p| p.y_nm);
        [xs().min().unwrap(), ys().min().unwrap(), xs().max().unwrap(), ys().max().unwrap()]
    };
    let centred = definition.assembly_label_paths("R12");
    let [x0, y0, x1, y1] = bounds(&centred);
    assert!(((x0 + x1) / 2 - 2_000_000).abs() <= 1 && ((y0 + y1) / 2 + 1_000_000).abs() <= 1, "the lettering is centred on the body");
    assert_ne!(centred, definition.assembly_label_paths("R1"), "the text is the designator");
    assert!(definition.assembly_label_paths("").is_empty());

    let position = Point { x_nm: 500_000, y_nm: 250_000 };
    let size = crate::board::reference::Size { height_nm: 2_000_000, stroke_width_nm: 200_000 };
    definition.assembly_label = Some(AssemblyLabel { position: Some(position), rotation: None, size: Some(size) });
    let [ux0, uy0, ux1, uy1] = bounds(&definition.assembly_label_paths("R12"));
    assert!(((ux0 + ux1) / 2 - position.x_nm).abs() <= 1 && ((uy0 + uy1) / 2 - position.y_nm).abs() <= 1, "the lettering is centred on the position");
    assert!(ux1 - ux0 > x1 - x0 && uy1 - uy0 > y1 - y0, "a larger size draws larger text");
    definition.assembly_label = Some(AssemblyLabel { rotation: Some(90), ..definition.assembly_label.unwrap() });
    let [tx0, ty0, tx1, ty1] = bounds(&definition.assembly_label_paths("R12"));
    assert!(((tx0 + tx1) / 2 - position.x_nm).abs() <= 1 && ((ty0 + ty1) / 2 - position.y_nm).abs() <= 1, "it turns about its centre");
    assert!(((ty1 - ty0) - (ux1 - ux0)).abs() <= 2 && ((tx1 - tx0) - (uy1 - uy0)).abs() <= 2, "a quarter turn swaps the extents");
}

/// Without a fabrication body, a circular pad bounds the body by its diameter at any rotation,
/// so turning it does not move the default label; other shapes use their rotated contour.
#[test]
fn circular_pad_rotation_does_not_move_the_body_centre() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.graphics.clear();
    definition.artwork.clear();
    let circle = RectPad {
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
        shape: PadShape::Circle,
        corner_radius_nm: 0,
        ..definition.pads[0].clone()
    };
    definition.pads = vec![circle.clone(), RectPad { number: "2".into(), center: Point { x_nm: 10_000_000, y_nm: 0 }, rotation: 45, ..circle }];
    assert_eq!(definition.body_centre(), Point { x_nm: 5_000_000, y_nm: 0 }, "a turned circle keeps its bounds");
    definition.pads[1].shape = PadShape::Rectangle;
    assert!(definition.body_centre().x_nm > 5_000_000, "a turned rectangle reaches further");
}

/// Without a fabrication body, a pad bounds the body by the copper it has on the mounting face:
/// an offset override moves the bounds, a pad without one keeps its base land, and an omitted
/// mounting-face land adds no bounds at all.
#[test]
fn mounting_face_copper_override_bounds_the_body() {
    use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack};
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.graphics.clear();
    definition.artwork.clear();
    let circle = RectPad {
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
        shape: PadShape::Circle,
        corner_radius_nm: 0,
        pad_stack: None,
        ..definition.pads[0].clone()
    };
    definition.pads = vec![circle.clone(), RectPad { number: "2".into(), center: Point { x_nm: 10_000_000, y_nm: 0 }, ..circle }];
    assert_eq!(definition.body_centre(), Point { x_nm: 5_000_000, y_nm: 0 }, "pads without an override keep their base-land bounds");
    let mounting =
        |feature| Some(Box::new(PadStack { copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature }], ..PadStack::default() }));
    // The override moves pad 2's copper 2 mm right: the body now spans -1 mm to 13 mm.
    let moved = OffsetLand { geometry: definition.pads[1].land(), offset: Point { x_nm: 2_000_000, y_nm: 0 } };
    definition.pads[1].pad_stack = mounting(LayerFeature::Shape { land: moved });
    let centre = definition.body_centre();
    assert!((centre.x_nm - 6_000_000).abs() <= 2 && centre.y_nm.abs() <= 2, "the overriding mounting-face copper bounds the body: {centre:?}");
    // Omitting pad 2's mounting-face copper leaves only pad 1, centred on the origin.
    definition.pads[1].pad_stack = mounting(LayerFeature::Omitted);
    let centre = definition.body_centre();
    assert!(centre.x_nm.abs() <= 2 && centre.y_nm.abs() <= 2, "an omitted land does not count its base land as copper: {centre:?}");
}

/// A rotated oval or rounded rectangle bounds the body by its rounded copper outline, not by the
/// corners of its unrounded rectangle, so the default label sits on the copper's true centre.
#[test]
fn rotated_rounded_pads_bound_the_body_by_their_contour() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.graphics.clear();
    definition.artwork.clear();
    let circle = RectPad {
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
        shape: PadShape::Circle,
        corner_radius_nm: 0,
        ..definition.pads[0].clone()
    };
    let oval = RectPad {
        number: "2".into(),
        center: Point { x_nm: 10_000_000, y_nm: 0 },
        width_nm: 4_000_000,
        rotation: 45,
        shape: PadShape::Oval,
        ..circle.clone()
    };
    definition.pads = vec![circle, oval];
    // The oval's right end reaches 10 mm + 1 mm * cos 45 degrees + its 1 mm end radius.
    let centre = definition.body_centre();
    assert!((centre.x_nm - 5_353_553).abs() <= 2, "the oval's rounded end bounds the body: {centre:?}");
    assert!(centre.y_nm.abs() <= 2, "the oval is symmetric about the axis: {centre:?}");
    definition.pads[1].shape = PadShape::RoundedRectangle;
    definition.pads[1].corner_radius_nm = 500_000;
    // 10 mm + (1.5 mm + 0.5 mm) * cos 45 degrees + the 0.5 mm corner radius.
    let centre = definition.body_centre();
    assert!((centre.x_nm - 5_457_107).abs() <= 2, "the rounded corner bounds the body: {centre:?}");
}

/// Pads near the ±100 mm coordinate limit can have copper extents whose raw bounding-box centre
/// lies past ±100 mm; `body_centre()` clamps the default so an explicit custom label stays valid.
#[test]
fn body_centre_clamps_extreme_pad_extents_within_offset_limit() {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = CURRENT_FORMAT.into();
    definition.graphics.clear();
    definition.artwork.clear();
    let template =
        RectPad { width_nm: 200_000, height_nm: 200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0, ..definition.pads[0].clone() };
    definition.pads = vec![
        RectPad { number: "1".into(), center: Point { x_nm: 99_000_000, y_nm: -99_000_000 }, ..template.clone() },
        RectPad {
            number: "2".into(),
            center: Point { x_nm: 100_000_000, y_nm: -100_000_000 },
            width_nm: 10_000_000,
            height_nm: 10_000_000,
            ..template
        },
    ];
    definition.validate().unwrap();
    assert_eq!(definition.body_centre(), Point { x_nm: MAX_OFFSET_NM, y_nm: -MAX_OFFSET_NM });
    let explicit = AssemblyLabel { position: Some(definition.assembly_label().position), ..AssemblyLabel::default() };
    assert!(explicit.validate().is_ok());
}

/// Fixture: a footprint authored in the Footprint Editor saves as format 22 even without assembly
/// label or courtyard settings, and adding, reopening and resetting the settings keeps format 22.
/// Forking an existing footprint writes a new format-22 footprint and leaves the original in its own format.
#[test]
fn new_footprints_save_as_format_22() {
    use crate::authoring::{Action, Item, Kind};
    let metadata = |item: &Item, assembly_label: Option<Option<AssemblyLabel>>| Action::Metadata {
        name: item.name.clone(),
        license: item.license.clone(),
        source: item.source.clone(),
        reference_prefix: item.reference_prefix.clone(),
        default_value: item.default_value.clone(),
        symbol_settings: None,
        footprint_reference: None,
        courtyard_required: None,
        assembly_label: assembly_label.map(Box::new),
    };
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    assert_eq!(editor.snapshot().footprint().unwrap().format, CURRENT_FORMAT);
    assert_eq!(editor.snapshot().format(), "pcbcraft-library-item/1", "the editor draft keeps its format");
    let label = AssemblyLabel { rotation: Some(180), ..AssemblyLabel::default() };
    editor.execute(editor.revision(), metadata(&editor.snapshot(), Some(Some(label)))).unwrap();
    let definition = editor.snapshot().footprint().unwrap();
    assert_eq!((definition.format.as_str(), definition.assembly_label), (CURRENT_FORMAT, Some(label)));
    let reopened = Item::edit_footprint(&definition).unwrap().footprint().unwrap();
    assert_eq!((reopened.format, reopened.assembly_label), (definition.format.clone(), Some(label)), "reopening keeps the settings");
    editor.execute(editor.revision(), metadata(&editor.snapshot(), Some(None))).unwrap();
    let reset = editor.snapshot().footprint().unwrap();
    assert_eq!((reset.format.as_str(), reset.assembly_label), (CURRENT_FORMAT, None), "reset keeps format 22");
    let reopened = Item::edit_footprint(&reset).unwrap();
    assert_eq!(reopened.footprint().unwrap().format, CURRENT_FORMAT, "a reopened footprint keeps format 22");
    assert_eq!(serde_json::to_value(&reopened).unwrap()["format"], "pcbcraft-library-item/1");

    let original = basic_components("resistor-0402").unwrap();
    let mut fork = crate::authoring::Session::new(Item::from_footprint(&original).unwrap(), false).unwrap();
    assert_eq!(fork.snapshot().footprint().unwrap().format, CURRENT_FORMAT, "a fork is a new footprint");
    assert_eq!(write_saved(&original).unwrap(), write_saved(&basic_components("resistor-0402").unwrap()).unwrap());
    assert_eq!(original.format, LEGACY_FORMAT, "the existing footprint keeps its format");
    fork.execute(fork.revision(), metadata(&fork.snapshot(), Some(Some(label)))).unwrap();
    let labelled = fork.snapshot().footprint().unwrap();
    assert_eq!(labelled.format, CURRENT_FORMAT);
    assert_eq!(labelled.pads, original.pads);

    let s = place_mounting_fixture(fork.snapshot().as_ref(), false);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let pinned = saved.iter().find(|(path, _)| path.starts_with("library/footprints/") && path.contains(&labelled.id)).unwrap().1;
    let pinned: Value = serde_json::from_slice(pinned).unwrap();
    assert_eq!((pinned["format"].as_str(), &pinned["assembly_label"]), (Some(CURRENT_FORMAT), &json!({"rotation":180})));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved, "a placed format-22 footprint re-saves unchanged");
}

/// Load an authored fixture and place its mapped component. Route tests optionally connect
/// terminal 1 to a real schematic net before accepting the board's source.
fn place_mounting_fixture(item: &crate::authoring::Item, connected: bool) -> Session {
    let definition = item.footprint().unwrap();
    let mut s = session();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Synthetic mounting fixture","license":definition.license})
            .to_string();
    let native = item.export_native().unwrap().to_string();
    s.execute("library.load_source", &json!({"source":"mounting-fixture","documents":{"library.json":manifest,"footprints/mounting.json":native}}))
        .unwrap();
    let first = symbol(&mut s, "resistor");
    let component = s.project().unwrap().components().next().unwrap().id();
    if connected {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":12_700_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let second = s.project().unwrap().symbols().last().unwrap();
        let second_component = format!("component-{}", second.component);
        let second = second.id();
        s.apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"},"expected_revision":s.revision()}),
        )
        .unwrap();
        // The reviewed baseline requires assignments even for components left unplaced.
        let package = basic_components("resistor-0402").unwrap();
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({"component":second_component,"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(crate::ASSIGN_FOOTPRINT, &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"2","2":"1"},"expected_revision":s.revision()})).unwrap();
    s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s
}

/// Board and pad anchor for an interactive route to one non-plated opening.
fn mounting_route_fixture(connected: bool) -> Session {
    use crate::authoring::{Action, Item, Kind, Primitive};
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let hole = CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new() };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
    place_mounting_fixture(editor.snapshot().as_ref(), connected)
}

/// The NPTH envelope takes precedence when the same schematic fragment carries a designator
/// lock. Round-trip both properties, and reject a downgrade that would hide the hole capability.
#[test]
fn schematic_clipboard_roundtrips_npth_with_a_designator_lock() {
    let mut source = mounting_route_fixture(false);
    let project = source.project().unwrap();
    let symbol = &project.symbols()[0];
    let part = project.component(symbol).unwrap();
    let id = symbol.id();
    let sheet = project.sheet_target().id();
    let fields = json!({"symbol":id,"reference":part.reference(),"value":part.value(),
        "designator_locked":true,"expected_revision":source.revision()});
    source.apply(crate::SET_SYMBOL_FIELDS, &fields).unwrap();
    let copied = source
        .execute(crate::clipboard::COPY, &json!({"sheet":sheet,"items":{"symbols":[id],"wires":[]},"expected_revision":source.revision()}))
        .unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    let mut envelope: Value = serde_json::from_str(text).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/6");
    let fragment = crate::clipboard::Fragment::from_text(text).unwrap();
    assert!(fragment.hole_content() == crate::clipboard::HoleContent::Npth);
    assert!(fragment.project.components().any(|part| part.designator_locked()));
    let mut target = Session::default();
    target.apply("project.new", &json!({"create_board":false})).unwrap();
    target.apply(crate::clipboard::PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":target.revision()})).unwrap();
    let pasted = target.project().unwrap();
    assert!(pasted.components().any(|part| part.designator_locked()));
    assert!(pasted.schematic_packages.definitions.values().any(|definition| !definition.non_plated_holes.is_empty()));
    envelope["format"] = json!("pcbcraft-clipboard/3");
    assert!(matches!(crate::clipboard::Fragment::from_text(&envelope.to_string()),
        Err(crate::CommandError::InvalidParams(message)) if message.contains("format does not match its pinned footprint holes")));
}

/// Make a legal thin track to a via on the right side of the opening. Optionally continue
/// after that first transition and return to the initial layer at a distant second via.
fn mounting_route(s: &Session, distance_nm: i64, two_transitions: bool) -> Value {
    use crate::board::track::tests::{copper_layers, view};
    let board = view(s);
    let layers = copper_layers(s);
    let footprint = board.footprints().next().unwrap();
    let start = footprint.pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let hole = &footprint.non_plated_holes[0];
    let end = Point { x_nm: hole.center.x_nm + distance_nm, y_nm: hole.center.y_nm };
    let mut points = vec![start, Point { x_nm: start.x_nm, y_nm: -3_000_000 }, Point { x_nm: end.x_nm, y_nm: -3_000_000 }, end];
    let mut changes = vec![json!({"at":3,"layer":layers[1]})];
    if two_transitions {
        points.push(Point { x_nm: end.x_nm + 4_000_000, y_nm: end.y_nm });
        changes.push(json!({"at":4,"layer":layers[0]}));
    }
    json!({"board":board.target.board,"layer":layers[0],"points":points,"layer_changes":changes,
        "width_nm":200_000,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})
}

/// Use the same resumed candidate validation as interactive Finish, without adopting the edit.
fn prepare_mounting_route(s: &Session, params: &Value) -> Result<crate::board::track::preparation::PreparedCopperEdit, crate::CommandError> {
    let target = crate::board::track::tests::view(s).target;
    let source = s.copper_preparation(target).unwrap();
    let mut job = s.prepare_interactive_route_with(&source, params)?;
    assert!((0..256).any(|_| job.step(32)), "synthetic route preparation finishes");
    job.take_result().map(|result| result.expect("completed job has a verdict"))
}

/// Finish checks earlier transitions again after the route's global via size grows.
#[test]
fn interactive_finish_rechecks_earlier_vias_at_final_diameter() {
    let mut s = mounting_route_fixture(false);
    let first = mounting_route(&s, 2_200_000, false);
    assert!(prepare_mounting_route(&s, &first).is_ok(), "first via fits at the adopted diameter");
    let mut full = mounting_route(&s, 2_200_000, true);
    assert!(prepare_mounting_route(&s, &full).is_ok(), "both transitions fit the original size");
    full["via_diameter_nm"] = json!(1_400_000);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let error = prepare_mounting_route(&s, &full).err().expect("growing the first via intersects the opening");
    assert!(error.to_string().contains("Via land at (5200000, 5000000)"), "{error}");
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    assert_eq!(s.revision(), revision);
    s.apply(crate::ADD_TRACKS, &full).unwrap();
    assert_eq!(crate::board::track::tests::view(&s).vias().len(), 2, "direct DRC fixture edits are still available");
}

/// A via touching no saved copper still inherits the stricter class of its candidate track.
#[test]
fn interactive_via_uses_the_connected_route_clearance() {
    use crate::nets::{Anchor, AnchorKind, ClassTarget};
    use uuid::Uuid;
    let mut s = mounting_route_fixture(true);
    let initial = mounting_route(&s, 2_350_000, false);
    assert!(prepare_mounting_route(&s, &initial).is_ok(), "0.45 mm clears the board default");
    s.apply(crate::net_classes::CREATE, &json!({"name":"Mounting clearance","rules":{"clearance_nm":500_000},"expected_revision":s.revision()}))
        .unwrap();
    let project = s.project().unwrap();
    let placed = crate::board::track::tests::view(&s).footprints().next().unwrap();
    let object = *project.components.iter().find(|(_, component)| component.id() == placed.component).unwrap().0;
    let anchor =
        Anchor { kind: AnchorKind::Terminal, project: project.id, scope: project.net_scope(), occurrence: Uuid::nil(), object, terminal: "1".into() };
    let class = project.net_classes().definitions[0].id;
    s.apply(crate::nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor},"classes":[class],"expected_revision":s.revision()})).unwrap();
    let classified = mounting_route(&s, 2_350_000, false);
    let error = prepare_mounting_route(&s, &classified).err().expect("0.45 mm does not satisfy the route's 0.50 mm rule");
    assert!(error.to_string().contains("Via land at (5350000, 5000000)"), "{error}");
    let farther = mounting_route(&s, 2_410_000, false);
    assert!(prepare_mounting_route(&s, &farther).is_ok(), "0.51 mm satisfies that same rule");
}

/// Author two physical holes next to two mapped electrical pads, then place the
/// package using the same native authoring and board transactions as clients.
#[test]
fn circular_npth_is_mechanical_through_transform_copy_history_and_reopen() {
    use crate::authoring::{Action, Item, Kind, Primitive};
    use crate::board::{clearance::ObstacleId, clipboard, geometry::Contour};
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let legacy = editor.snapshot().encode().unwrap();
    let centers = [Point { x_nm: 3_000_000, y_nm: 5_000_000 }, Point { x_nm: -4_000_000, y_nm: 6_000_000 }];
    for center in centers {
        editor
            .execute(
                editor.revision(),
                Action::Insert {
                    primitive: Primitive::NonPlatedHole { hole: CircularNpth { center, diameter_nm: 3_200_000, machining: Vec::new() } },
                },
            )
            .unwrap();
    }
    let before = editor.snapshot();
    let draft = before.encode().unwrap();
    assert_eq!(Item::decode(&draft).unwrap(), *before);
    assert_eq!(serde_json::from_slice::<Value>(&legacy).unwrap()["format"], "pcbcraft-library-item/1");
    let mut wrong_envelope = serde_json::from_slice::<Value>(&draft).unwrap();
    assert_eq!(wrong_envelope["format"], "pcbcraft-library-item/3");
    wrong_envelope["format"] = json!("pcbcraft-library-item/1");
    assert_eq!(Item::decode(&serde_json::to_vec(&wrong_envelope).unwrap()).unwrap_err(), "Invalid or oversized native library item.");
    let current = editor.revision();
    let invalid =
        Action::Insert { primitive: Primitive::NonPlatedHole { hole: CircularNpth { center: centers[0], diameter_nm: 0, machining: Vec::new() } } };
    for (revision, expected) in [
        (current - 1, "Library document changed; inspect it before editing."),
        (current, "invalid circular non-plated hole count, centre or finished diameter"),
    ] {
        assert_eq!(editor.execute(revision, invalid.clone()).unwrap_err(), expected);
        assert_eq!(editor.revision(), current);
        assert!(Arc::ptr_eq(&editor.snapshot(), &before));
    }
    editor.execute(current, Action::Undo).unwrap();
    assert_eq!(editor.snapshot().footprint().unwrap().non_plated_holes.len(), 1);
    editor.execute(editor.revision(), Action::Redo).unwrap();
    let definition = editor.snapshot().footprint().unwrap();
    assert_eq!(definition.non_plated_holes.len(), 2);
    assert_eq!(Item::edit_footprint(&definition).unwrap().footprint().unwrap().non_plated_holes, definition.non_plated_holes);

    let mut s = place_mounting_fixture(editor.snapshot().as_ref(), false);
    let target = s.project().unwrap().board_target().unwrap();
    let view = |p: &crate::Project| p.board_view(target).unwrap().footprints().next().unwrap().non_plated_holes;
    assert_eq!(view(s.project().unwrap()), definition.non_plated_holes);
    let original = s.snapshot().unwrap();
    let id = original.board_view(target).unwrap().footprints().next().unwrap().id;
    let project = s.inspect();
    let inspected = &project["project"]["board"]["footprints"][0];
    assert_eq!(inspected["pins"].as_array().unwrap().len(), 2);
    for hole in inspected["non_plated_holes"].as_array().unwrap() {
        assert_eq!(hole["span"], "through");
        assert_eq!(hole["plating"], "non_plated");
        assert_eq!(hole.get("net"), Some(&Value::Null));
        assert!(hole.get("number").is_none());
    }
    let board = original.board_view(target).unwrap();
    assert!(board.ratsnest().unwrap().lines.is_empty());
    assert_eq!(board.footprints().next().unwrap().pads.len(), 2);
    assert!(board.fabrication_outputs().unwrap_err().contains("Draw a closed Board Outline"));
    let query = s.clearance_query(target, 0).unwrap();
    let obstacles: Vec<_> = query.objects().iter().enumerate().filter(|(_, item)| item.mechanical).collect();
    assert_eq!(obstacles.len(), 2);
    for (index, item) in obstacles {
        assert!(item.intended_nets.is_empty());
        assert_eq!(item.layers.len(), 2);
        let at = item.at;
        // 1.6 mm finished radius and 0.1 mm probe radius give exact tangency.
        let at = Point { x_nm: at.x_nm + 1_700_000, y_nm: at.y_nm };
        let probe = Contour::capsule(at, at, 100_000.);
        for &layer in &item.layers {
            let results = query.probe(&probe, &[layer], None).unwrap();
            assert!(results.decisions.iter().any(|d| d.second == index && d.touches && d.clearance_violation && !d.conflicting_nets));
            let overlay = query.overlay().probe(&probe, &[layer], None).unwrap();
            assert!(
                overlay
                    .decisions
                    .iter()
                    .any(|d| { d.obstacle == ObstacleId::Source(index) && d.touches && d.clearance_violation && !d.conflicting_nets })
            );
            let err = query.probe(&probe, &[layer], Some(query.objects().len())).unwrap_err();
            assert_eq!(err.code(), crate::error_codes::ErrorCode::NotFound);
        }
        let request = crate::board::route::Request {
            mode: crate::board::route::Mode::Walkaround,
            merge_same_net: false,
            fixed: Vec::new(),
            head: item.at,
            target: Point { x_nm: item.at.x_nm + 10_000_000, y_nm: item.at.y_nm },
            layer: item.layers[0],
            origin: None,
            width_nm: 200_000,
            posture: crate::board::route::Posture::default(),
            flipped: false,
            previous: Vec::new(),
        };
        let plan = s.plan_route(&query, &request, 128, &|| false).unwrap();
        assert_eq!(plan.outcome, crate::board::route::Outcome::Blocked { last_legal: item.at });
        assert_eq!(plan.blocker.as_deref(), Some(item.name.as_str()));
    }

    s.apply(SET_FOOTPRINT_TRANSFORM, &json!({"footprint":id,"x_nm":0,"y_nm":0,"rotation":90,"side":"back","expected_revision":s.revision()}))
        .unwrap();
    let transformed = view(s.project().unwrap());
    assert_eq!(transformed.iter().map(|h| h.center).collect::<Vec<_>>(), centers.map(|c| Point { x_nm: c.y_nm, y_nm: c.x_nm }));
    let before_copy = s.snapshot().unwrap();
    let result = s.execute(clipboard::COPY, &json!({"items":{"footprints":[id]},"expected_revision":s.revision()})).unwrap();
    let text = result["clipboard"].as_str().unwrap();
    let mut envelope: Value = serde_json::from_str(text).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/7");
    let nested = envelope["circuits"][0]["text"].as_str().unwrap();
    let mut nested_envelope: Value = serde_json::from_str(nested).unwrap();
    assert_eq!(nested_envelope["format"], "pcbcraft-clipboard/6");
    nested_envelope["format"] = json!("pcbcraft-clipboard/1");
    assert!(matches!(crate::clipboard::Fragment::from_text(&nested_envelope.to_string()),
        Err(crate::CommandError::InvalidParams(message)) if message.contains("format does not match its pinned footprint holes")));
    envelope["format"] = json!("pcbcraft-clipboard/1");
    assert!(matches!(clipboard::BoardFragment::from_text(&envelope.to_string()),
        Err(crate::CommandError::InvalidParams(message)) if message.contains("format does not match its pinned footprint holes")));
    let fragment = clipboard::BoardFragment::from_text(text).unwrap();
    assert_eq!(fragment.to_text().unwrap(), text);
    let sheet = s.project().unwrap().sheet_target().id();
    let sources: std::collections::BTreeMap<_, _> = fragment
        .circuits()
        .iter()
        .map(|c| (c.source_sheet, clipboard::SchematicDestination { sheet, at: Point { x_nm: 0, y_nm: 100_000_000 } }))
        .collect();
    s.apply(clipboard::PASTE, &json!({"text":text,"x_nm":30_000_000,"y_nm":10_000_000,"schematic_targets":sources,"expected_revision":s.revision()}))
        .unwrap();
    let after_copy = s.snapshot().unwrap();
    let pasted = after_copy.board_view(target).unwrap().footprints().last().unwrap();
    assert!(pasted.bottom);
    assert_eq!(pasted.rotation, 90);
    assert_eq!(
        pasted.non_plated_holes,
        transformed
            .iter()
            .map(|hole| CircularNpth { center: Point { x_nm: hole.center.x_nm + 30_000_000, y_nm: hole.center.y_nm + 10_000_000 }, ..hole.clone() })
            .collect::<Vec<_>>()
    );
    let bytes = encode_documents(after_copy.clone()).unwrap();
    for reopened in [decode_documents(&bytes).unwrap(), decode_packed(&encode_packed(after_copy.clone()).unwrap()).unwrap().project] {
        assert_eq!(encode_documents(reopened.clone()).unwrap(), bytes);
        assert_eq!(reopened.board_view(target).unwrap().footprints().last().unwrap().non_plated_holes, pasted.non_plated_holes);
    }
    s.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before_copy, &s.snapshot().unwrap());
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);

    // Let the shared direct edit create a DRC case without relying on the interactive walker.
    s.apply(crate::ADD_VIA, &json!({"at":transformed[0].center,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    use crate::board::drc;
    let params = json!({"board":target.board});
    let sync = s.check_design(&params).unwrap();
    let mut job = s.design_check_job(&params).unwrap();
    for _ in 0..128 {
        if job.step(16) {
            break;
        }
    }
    let report = job.take_report().unwrap();
    assert!(report.violations.iter().any(|v| v.kind == drc::Kind::Clearance && v.message == "Non-plated hole touches copper" && v.nets.is_empty()));
    assert_eq!(json!(report), sync);
}

/// Library defaults and board adjustments compose before clipping, while authoring preserves pads.
#[test]
fn library_and_board_reference_offsets_are_additive() {
    use crate::authoring::{Action, FootprintReferenceSettings, Item};
    let original = basic_components("resistor-0402").unwrap();
    let mut editor = crate::authoring::Session::new(Item::from_footprint(&original).unwrap(), false).unwrap();
    let before = editor.snapshot();
    let default = Point { x_nm: 2_000_000, y_nm: -1_000_000 };
    editor
        .execute(
            editor.revision(),
            Action::Metadata {
                name: before.name.clone(),
                license: before.license.clone(),
                source: before.source.clone(),
                reference_prefix: before.reference_prefix.clone(),
                default_value: before.default_value.clone(),
                symbol_settings: None,
                footprint_reference: Some(FootprintReferenceSettings { enabled: true, offset: default }),
                courtyard_required: None,
                assembly_label: None,
            },
        )
        .unwrap();
    let changed = editor.snapshot().footprint().unwrap();
    assert_eq!(changed.pads, original.pads);
    assert_eq!(changed.graphics, original.graphics);
    assert_eq!(changed.silkscreen, original.silkscreen);
    let offset = Point { x_nm: -1_000_000, y_nm: -2_000_000 };
    let baseline = original.reference_paths("R12", Default::default(), super::super::DEFAULT_REFERENCE_OFFSET);
    let expected: Vec<Vec<Point>> = baseline
        .iter()
        .map(|path| path.iter().map(|p| Point { x_nm: p.x_nm + default.x_nm + offset.x_nm, y_nm: p.y_nm + default.y_nm + offset.y_nm }).collect())
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(changed.reference_paths("R12", Default::default(), offset), expected);
    let exported = editor.snapshot().export_native().unwrap();
    let parsed = read_saved(&serde_json::to_vec(&exported).unwrap()).unwrap();
    assert_eq!(parsed.reference_offset, Some(default));
    assert_eq!(parsed.reference_paths("R12", Default::default(), offset), expected);
}

/// All original definitions validate; rectangular geometry and a three-pin bijection survive
/// rotation, history and offline folder/archive decoding without changing schematic intent.
#[test]
fn smd_geometry_and_three_terminal_mappings_are_pinned_and_persistent() {
    for id in BASIC_COMPONENT_IDS {
        basic_components(id).unwrap().validate().unwrap();
    }
    let mut s = session();
    let r = symbol(&mut s, "resistor");
    let rfp = assign(&mut s, &r, "resistor-0402", json!({"1":"1","2":"2"}));
    let led = symbol(&mut s, "led");
    assign(&mut s, &led, "led-0402", json!({"1":"2","2":"1"}));
    let q = symbol(&mut s, "npn");
    assign(&mut s, &q, "sot23", json!({"1":"1","2":"2","3":"3"}));
    let header = symbol(&mut s, "connector");
    assign(&mut s, &header, "header-1x02-254", json!({"1":"1","2":"2"}));
    let snapshot = s.snapshot().unwrap();
    let board = snapshot.board_view(snapshot.board_target().unwrap()).unwrap();
    let resistor = board.footprints().find(|f| f.id == rfp).unwrap();
    assert_eq!(resistor.pads.len(), 2);
    let copper = resistor.pads[0].copper.unwrap();
    assert_eq!(copper[1].x_nm - copper[0].x_nm, 600_000);
    assert_eq!(copper[2].y_nm - copper[1].y_nm, 600_000);
    assert_eq!(resistor.pads[0].center.x_nm, -525_000);
    assert_eq!(resistor.pads[0].shape, PadShape::RoundedRectangle);
    assert_eq!(resistor.pads[0].corner_radius_nm, 150_000);
    assert_eq!(resistor.pads[0].drill_nm, None);
    let header = board.footprints().find(|f| f.definition == "header-1x02-254").unwrap();
    assert_eq!(header.pads[0].shape, PadShape::Rectangle);
    assert_eq!(header.pads[1].shape, PadShape::Circle);
    assert!(header.pads.iter().all(|pad| pad.drill_nm == Some(1_000_000) && pad.through_hole));
    let transistor = board.footprints().find(|f| f.component == snapshot.component(&snapshot.symbols()[2]).unwrap().id()).unwrap();
    assert_eq!(transistor.pads.len(), 3);
    let cathode = crate::schematic::Terminal::parse(&json!({"symbol":led,"terminal":"2"})).unwrap();
    assert_eq!(snapshot.pad_for_terminal(cathode).unwrap().inspect()["pad"], "1");
    for pin in snapshot.symbols().iter().flat_map(|s| s.terminals()) {
        let pad = snapshot.pad_for_terminal(pin).unwrap();
        assert_eq!(snapshot.terminal_for_pad(pad), Some(pin));
    }
    let bytes = encode_documents(snapshot.clone()).unwrap();
    assert!(bytes.contains_key("library/footprints/basic-components/resistor-0402.r4.json"));
    assert!(bytes.contains_key("library/footprints/basic-components/sot23.r5.json"));
    assert!(std::str::from_utf8(&bytes[&crate::persistence::test_board_path(&bytes)]).unwrap().contains(crate::persistence::CURRENT_BOARD_FORMAT));
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);
    assert_eq!(encode_documents(decode_packed(&encode_packed(snapshot.clone()).unwrap()).unwrap().project).unwrap(), bytes);
    let schematic = s.inspect()["project"]["schematic"].clone();
    s.apply(SET_FOOTPRINT_TRANSFORM, &json!({"footprint":rfp,"x_nm":2_000_000,"y_nm":1_000_000,"rotation":90,"expected_revision":s.revision()}))
        .unwrap();
    let changed = s.snapshot().unwrap();
    let rotated = changed.board_view(changed.board_target().unwrap()).unwrap().footprints().find(|f| f.id == rfp).unwrap();
    assert_eq!(rotated.pads[0].center, Point { x_nm: 2_000_000, y_nm: 1_525_000 });
    assert_eq!(s.inspect()["project"]["schematic"], schematic);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// An unavailable custom library still reopens from its exact saved copy. No built-in ID or
/// installed source is needed to resolve pad dimensions, graphics or component correspondence.
#[test]
fn pinned_custom_footprints_reopen_without_a_catalog_source() {
    let mut s = session();
    let r = symbol(&mut s, "resistor");
    assign(&mut s, &r, "resistor-0603", json!({"1":"1","2":"2"}));
    let mut docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let original = "library/footprints/basic-components/resistor-0603.r4.json";
    let mut definition: Value = serde_json::from_slice(&docs.remove(original).unwrap()).unwrap();
    definition["library"] = json!("offline-fixture");
    definition["id"] = json!("custom-resistor");
    definition["pads"][0]["width_nm"] = json!(900_000);
    docs.insert("library/footprints/offline-fixture/custom-resistor.r4.json".into(), serde_json::to_vec_pretty(&definition).unwrap());
    let mut board: Value = serde_json::from_slice(&docs[&crate::persistence::test_board_path(&docs)]).unwrap();
    board["footprints"][0]["library"] = json!("offline-fixture");
    board["footprints"][0]["definition"] = json!("custom-resistor");
    docs.insert(crate::persistence::test_board_path(&docs), serde_json::to_vec_pretty(&board).unwrap());
    let reopened = decode_documents(&docs).unwrap();
    let footprint = reopened.board_view(reopened.board_target().unwrap()).unwrap().footprints().next().unwrap();
    let copper = footprint.pads[0].copper.unwrap();
    assert_eq!(copper[1].x_nm - copper[0].x_nm, 900_000);
    let canonical = encode_documents(reopened.clone()).unwrap();
    assert_eq!(encode_documents(decode_documents(&canonical).unwrap()).unwrap(), canonical);
    assert!(basic_components("custom-resistor").is_none());
}

/// Invalid pad sets, malformed geometry, missing definitions and mismatched assignments
/// are refused without partial pinning, placement, history or coordinate changes.
#[test]
fn invalid_physical_footprints_and_mappings_are_atomic() {
    let mut s = session();
    let q = symbol(&mut s, "npn");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    for mapping in [json!({"1":"1","2":"2"}), json!({"1":"1","2":"1","3":"3"}), json!({"1":"1","2":"2","4":"3"})] {
        assert!(
            s.apply(PLACE_FOOTPRINT, &json!({"symbol":q,"definition":"sot23","mapping":mapping,"x_nm":0,"y_nm":0,"expected_revision":revision}))
                .is_err()
        );
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    assign(&mut s, &q, "sot23", json!({"1":"1","2":"2","3":"3"}));
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = "library/footprints/basic-components/sot23.r5.json";
    for (pointer, value) in [
        ("/pads/0/width_nm", json!(0)),
        ("/pads/1/number", json!("1")),
        ("/pads/0/center/x_nm", json!(i64::MIN)),
        ("/pads/0/corner_radius_nm", json!(-1)),
        ("/pads/0/corner_radius_nm", json!(700_000)),
        ("/pads/0/drill_nm", json!(100_000)),
        ("/pads/0/shape", json!("circle")),
        ("/format", json!("pcbcraft-footprint/2")),
        ("/assembly_label", json!({"rotation":90})),
    ] {
        let mut bad = docs.clone();
        let mut d: Value = serde_json::from_slice(&bad[path]).unwrap();
        let (parent, field) = pointer.rsplit_once('/').unwrap();
        d.pointer_mut(parent).unwrap().as_object_mut().unwrap().insert(field.into(), value);
        bad.insert(path.into(), serde_json::to_vec(&d).unwrap());
        assert!(decode_documents(&bad).is_err());
    }
    let mut missing = docs.clone();
    missing.remove(path);
    assert!(decode_documents(&missing).is_err());
    let mut old = docs.clone();
    let mut b: Value = serde_json::from_slice(&old[&crate::persistence::test_board_path(&old)]).unwrap();
    b["format"] = json!("pcbcraft-board/4");
    old.insert(crate::persistence::test_board_path(&old), serde_json::to_vec(&b).unwrap());
    assert!(decode_documents(&old).unwrap_err().contains("format 5"));
    assert!(crate::persistence::encode(s.snapshot().unwrap()).is_err());
}

/// Drill ownership and annulus dimensions are validated before a pinned project is adopted.
#[test]
fn plated_drills_require_all_copper_and_a_positive_annulus() {
    let mut s = session();
    let header = symbol(&mut s, "connector");
    assign(&mut s, &header, "header-1x02-254", json!({"1":"1","2":"2"}));
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = "library/footprints/basic-components/header-1x02-254.r3.json";
    for (field, value) in [
        ("drill_nm", json!(0)),
        ("drill_nm", json!(-1)),
        ("drill_nm", json!(1_700_000)),
        ("drill_nm", json!(null)),
        ("copper", json!("component_side")),
    ] {
        let mut bad = docs.clone();
        let mut definition: Value = serde_json::from_slice(&bad[path]).unwrap();
        definition["pads"][0][field] = value;
        bad.insert(path.into(), serde_json::to_vec(&definition).unwrap());
        assert!(decode_documents(&bad).is_err());
    }
}

/// Physical mappings, per-sheet net annotations and pinned geometry survive a multi-sheet
/// folder/archive round trip and resolve independently of the requesting schematic projection.
#[test]
fn physical_footprints_on_multiple_sheets_share_the_board_without_aliasing_nets() {
    let mut s = session();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Aux","expected_revision":s.revision()})).unwrap();
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| (sheet.target, sheet.name.to_owned())).collect();
    for (target, _) in &sheets {
        let mut symbols = Vec::new();
        for x in [-10_000_000, 10_000_000] {
            s.apply(PLACE_SYMBOL, &json!({"sheet":target.sheet,"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
            symbols.push(s.project().unwrap().for_sheet(*target).unwrap().symbols().last().unwrap().id());
        }
        s.apply(crate::CONNECT_PINS,&json!({"sheet":target.sheet,"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()})).unwrap();
        s.apply(PLACE_FOOTPRINT,&json!({"sheet":target.sheet,"symbol":symbols[0],"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let snapshot = s.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    for (sheet, _) in &sheets {
        let projected = snapshot.for_sheet(*sheet).unwrap();
        let footprints: Vec<_> = projected.board_view(target).unwrap().footprints().collect();
        assert_eq!(footprints.len(), 2);
        for (index, (footprint, _)) in footprints.iter().zip(&sheets).enumerate() {
            assert_eq!(footprint.pads.iter().find(|pad| pad.number == "2").unwrap().net, Some(format!("Net-{:04}", index + 1)));
            assert_eq!(footprint.pads.iter().find(|pad| pad.number == "1").unwrap().net, None);
        }
    }
    for symbol in snapshot.all_symbols() {
        for terminal in symbol.terminals() {
            if let Some(pad) = snapshot.pad_for_terminal(terminal) {
                assert_eq!(snapshot.terminal_for_pad(pad), Some(terminal));
            }
        }
    }
    let docs = encode_documents(snapshot.clone()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    assert_eq!(encode_documents(decode_packed(&encode_packed(snapshot).unwrap()).unwrap().project).unwrap(), docs);
}

/// Expanded defaults retain exact native maps and offline geometry, including header pitch and polarity.
#[test]
fn expanded_defaults_place_and_reopen_without_installed_sources() {
    let mut s = session();
    let mut x = 0;
    for (symbol_id, footprint_id, map) in [
        ("resistor", "resistor-0805", json!({"1":"1","2":"2"})),
        ("resistor", "resistor-1206", json!({"1":"1","2":"2"})),
        ("diode", "sod123", json!({"1":"1","2":"2"})),
        ("npn", "sot323", json!({"1":"1","2":"2","3":"3"})),
        ("header-3", "header-1x03-254", json!({"1":"1","2":"2","3":"3"})),
        ("header-4", "header-1x04-254", json!({"1":"1","2":"2","3":"3","4":"4"})),
        ("header-6", "header-1x06-254", json!({"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"})),
        ("header-8", "header-1x08-254", json!({"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6","7":"7","8":"8"})),
        ("header-2x3", "header-2x03-254", json!({"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"})),
    ] {
        let definition = s.libraries().latest_symbol("basic-components", symbol_id).unwrap();
        s.apply(PLACE_SYMBOL, &json!({"library":"basic-components","definition":symbol_id,"definition_revision":definition.revision(),"definition_digest":crate::library::sources::symbol_digest(&definition).unwrap(),"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let id = s.project().unwrap().symbols().last().unwrap().id();
        assign(&mut s, &id, footprint_id, map);
        x += 20_000_000;
    }
    let pinned = s.snapshot().unwrap();
    let documents = encode_documents(pinned.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), documents);
    s.set_builtin_library_enabled("basic-components", false).unwrap();
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &pinned));
    let dual = basic_components("header-2x03-254").unwrap();
    assert_eq!(dual.pads[0].center, Point { x_nm: -1_270_000, y_nm: -2_540_000 });
    assert_eq!(dual.pads[1].center, Point { x_nm: 1_270_000, y_nm: -2_540_000 });
    assert_eq!(dual.pads[0].shape, PadShape::Rectangle);
    assert_eq!(basic_components("sod123").unwrap().pads[0].number, "1");
}

/// The compound transaction must refuse exact track contact with a non-plated opening even
/// at zero copper clearance, while a one-nanometre separation remains legal.
#[test]
fn compound_replacement_rejects_zero_clearance_hole_tangency() {
    use crate::board::{
        rules::SET_RULES,
        track::tests::{copper_layers, view},
    };
    let mut s = mounting_route_fixture(false);
    let mut rules = view(&s).effective_rules().values;
    rules.clearance_nm = 0;
    s.apply(SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    let layer = copper_layers(&s)[0];
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let (start, end) = (point(-2_000_000, 8_000_000), point(8_000_000, 8_000_000));
    s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"points":[start,end],"width_nm":250_000,"expected_revision":s.revision()})).unwrap();
    let track = view(&s).tracks()[0].id;
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let params = |y| {
        let path = [start, point(start.x_nm, y), point(end.x_nm, y), end];
        json!({"layer":layer,"width_nm":250_000,"points":[point(10_000_000,8_000_000),point(12_000_000,8_000_000)],
            "replacements":[{"track":track,"points":path}],"expected_revision":revision})
    };
    let error = s.apply(crate::ADD_TRACKS, &params(6_725_000)).unwrap_err();
    assert!(error.to_string().contains("violates copper clearance"), "{error}");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    s.apply(crate::ADD_TRACKS, &params(6_725_001)).unwrap();
    assert_eq!(s.revision(), revision + 1);
}

#[test]
fn zone_fill_clears_non_plated_openings_without_electrical_contact() {
    use crate::board::{
        drc, fill,
        track::tests::{copper_layers, view},
        zones::Options,
    };

    let mut s = mounting_route_fixture(true);
    drc::tests::outline(&mut s);
    let v = view(&s);
    let footprint = v.footprints().next().unwrap();
    let hole = &footprint.non_plated_holes[0];
    let target = v.net_class_target_for_copper(&format!("{}:2", footprint.id)).unwrap().unwrap();
    let bounds = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    for layer in copper_layers(&s) {
        s.apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"target":target,"points":bounds,
            "options":Options{connection:crate::board::zones::Connection::Solid,..Options::default()},
            "expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let v = view(&s);
    let result = fill::compute(v).unwrap();
    assert_eq!(result.zones.len(), 2);
    let clearance = v.effective_rules().values.clearance_nm;
    let edge = hole.center.x_nm + hole.diameter_nm / 2 + clearance;
    let conductor_count = result.copper.pads.len() + result.copper.tracks.len() + result.copper.vias.len();
    for zone in &result.zones {
        assert_eq!(zone.islands.len(), 1);
        let island = &zone.islands[0];
        assert!(island.contacts.iter().all(|i| *i < conductor_count));
        assert_eq!(island.region.contains([edge - 10_000, hole.center.y_nm]).unwrap(), Some(false));
        assert_eq!(island.region.contains([edge + 10_000, hole.center.y_nm]).unwrap(), Some(true));
    }
}

/// The full reference survives a clearance concern at the +0.1 mm Y offset from #613.
#[test]
fn reference_preview_warns_without_trimming_the_ink() {
    use crate::authoring::{Item, Kind};
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.reference_font = Some("pcbcraft-technical-1".into());
    let preview = |item: &Item| item.footprint().unwrap().reference_preview("REF", Default::default(), super::super::DEFAULT_REFERENCE_OFFSET);
    let (paths, trimmed) = preview(&item);
    assert!(!paths.is_empty());
    assert!(!trimmed, "the default offset clears the pads");
    item.reference_offset = Some(Point { x_nm: 0, y_nm: 100_000 });
    let (paths, trimmed) = preview(&item);
    assert!(trimmed, "+0.1 mm Y moves the reference into the clearance");
    let printed = item.footprint().unwrap().reference_paths("REF", Default::default(), super::super::DEFAULT_REFERENCE_OFFSET);
    assert_eq!(paths, printed, "fabrication and the preview retain the same strokes");
    item.reference_offset = Some(Point { x_nm: 0, y_nm: -100_000 });
    assert!(!preview(&item).1, "moving out of the clearance clears the warning");
}

/// Build a 10-hole module footprint through shared authoring commands: ten 0.8 mm circular
/// plated through-hole pads on a 1.27 mm pitch along `x = 0`, plus an optional interior SMD
/// pad to verify that non-castellated sibling pads keep normal outline checks.
fn castellated_module_item(castellated: bool, extra_pad_x_nm: Option<i64>) -> crate::authoring::Item {
    module_item_with_lands(castellated, extra_pad_x_nm, None)
}

fn module_item_with_lands(
    castellated: bool,
    extra_pad_x_nm: Option<i64>,
    first_opposite_land: Option<crate::board::padstack::LandGeometry>,
) -> crate::authoring::Item {
    use crate::authoring::{Action, Item, Kind, Primitive};
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::Delete { objects: vec![1, 2] }).unwrap();
    for index in 0..10_i64 {
        let pad = RectPad {
            number: (index + 1).to_string(),
            center: Point { x_nm: 0, y_nm: (index + 1) * 1_270_000 },
            width_nm: 1_500_000,
            height_nm: 1_500_000,
            rotation: 0,
            shape: PadShape::Circle,
            copper: CopperBinding::AllCopper,
            corner_radius_nm: 0,
            drill_nm: Some(800_000),
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: if index == 0 { first_opposite_land.clone() } else { None },
            pad_stack: None,
            process: None,
            castellated,
        };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    }
    if let Some(x_nm) = extra_pad_x_nm {
        let pad = RectPad {
            number: "11".into(),
            center: Point { x_nm, y_nm: 6_000_000 },
            width_nm: 800_000,
            height_nm: 800_000,
            rotation: 0,
            shape: PadShape::Rectangle,
            copper: CopperBinding::ComponentSide,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
            castellated: false,
        };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    }
    editor.snapshot().as_ref().clone()
}

/// Run the resumable checker the editor uses to completion and return its report.
fn design_check_job_report(s: &Session, params: &Value) -> crate::board::drc::Report {
    let mut job = s.design_check_job(params).unwrap();
    assert!((0..256).any(|_| job.step(16)), "the synthetic check finishes");
    job.take_report().unwrap()
}

/// Place a footprint built through shared commands onto a configured board with a closed
/// 20 mm x 20 mm rectangular outline whose left edge lies on `x = 0`.
fn place_castellated_board(item: &crate::authoring::Item, x_nm: i64) -> Session {
    place_castellated_board_at(item, x_nm, 0)
}

fn place_castellated_board_at(item: &crate::authoring::Item, x_nm: i64, y_nm: i64) -> Session {
    let definition = item.footprint().unwrap();
    let mut s = session();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Castellated module fixture","license":definition.license})
            .to_string();
    let native = item.export_native().unwrap().to_string();
    s.execute("library.load_source", &json!({"source":"castellated-fixture","documents":{"library.json":manifest,"footprints/module.json":native}}))
        .unwrap();
    symbol(&mut s, "resistor");
    let component = s.project().unwrap().components().next().unwrap().id();
    let unused: Vec<_> = definition.pads.iter().skip(2).map(|pad| &pad.number).collect();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"unconnected_pads":unused,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":y_nm,"expected_revision":s.revision()})).unwrap();
    let project = s.project().unwrap();
    let outline_layer = project
        .board_view(project.board_target().unwrap())
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer": outline_layer,
            "closed": true,
            "points": [
                {"x_nm": 0, "y_nm": 0},
                {"x_nm": 20_000_000, "y_nm": 0},
                {"x_nm": 20_000_000, "y_nm": 20_000_000},
                {"x_nm": 0, "y_nm": 20_000_000}
            ],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s
}

/// Done test: a module footprint with 10 castellated 0.8 mm plated holes on a 1.27 mm pitch
/// centered on the board outline passes DRC with 0 outline findings and lists all 10
/// castellated positions in the plated drill file header; the identical unflagged footprint
/// produces 10 `edge_clearance` findings and 0 castellation header lines.
#[test]
fn castellated_module_edge_passes_drc_and_writes_drill_header() {
    let flagged_item = castellated_module_item(true, None);
    assert_eq!(flagged_item.format(), "pcbcraft-library-item/17");
    assert_eq!(flagged_item.export_native().unwrap()["format"], CASTELLATED_FORMAT);

    let flagged = place_castellated_board(&flagged_item, 0);
    let sync = flagged.check_design(&json!({})).unwrap();
    assert_eq!(sync["counts"]["outside_board"].as_u64().unwrap_or(0), 0, "{sync}");
    assert_eq!(sync["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{sync}");
    assert_eq!(json!(design_check_job_report(&flagged, &json!({}))), sync);

    let outputs = flagged.export_fabrication(&json!({})).unwrap();
    let pth = outputs.iter().find(|file| file.name.ends_with("-PTH.drl")).unwrap();
    let cast_lines: Vec<&str> = pth.contents.lines().filter(|line| line.starts_with("; CASTELLATED ")).collect();
    assert_eq!(cast_lines.len(), 10, "expected 10 castellated header comments:\n{}", pth.contents);
    for (index, line) in cast_lines.iter().enumerate() {
        let y_mm = format!("{:.6}", ((index + 1) as f64) * 1.27);
        assert_eq!(*line, format!("; CASTELLATED X0.000000 Y-{y_mm}"));
    }
    assert!(pth.contents.contains("T1C0.800\n"), "plated 0.8 mm drill tool must remain:\n{}", pth.contents);

    let unflagged_item = castellated_module_item(false, None);
    assert_eq!(unflagged_item.format(), "pcbcraft-library-item/1");
    assert_eq!(unflagged_item.export_native().unwrap()["format"], CURRENT_FORMAT);

    let mut pads = flagged_item.footprint().unwrap().pads;
    for pad in &mut pads {
        assert!(pad.castellated);
        pad.castellated = false;
    }
    assert_eq!(pads, unflagged_item.footprint().unwrap().pads, "only the markers should differ");

    let unflagged = place_castellated_board(&unflagged_item, 0);
    let control = unflagged.check_design(&json!({})).unwrap();
    assert_eq!(control["counts"]["outside_board"].as_u64().unwrap_or(0), 0, "{control}");
    assert_eq!(control["counts"]["edge_clearance"].as_u64().unwrap_or(0), 10, "{control}");
    assert_eq!(json!(design_check_job_report(&unflagged, &json!({}))), control);

    let control_outputs = unflagged.export_fabrication(&json!({})).unwrap();
    let control_pth = control_outputs.iter().find(|file| file.name.ends_with("-PTH.drl")).unwrap();
    assert!(!control_pth.contents.contains("; CASTELLATED "), "unflagged board must omit castellation header:\n{}", control_pth.contents);
    let expected_hits: Vec<_> = (1..=10).map(|i| format!("X0.000000Y-{:.6}", f64::from(i) * 1.27)).collect();
    for file in [pth, control_pth] {
        let hits: Vec<_> = file.contents.lines().filter(|line| line.starts_with('X')).collect();
        assert_eq!(hits, expected_hits, "plated drill coordinates in {}", file.name);
    }
}

/// Castellated exemption applies only within half the finished drill diameter of a closed
/// outline edge (our choice) and never exempts non-castellated sibling pads on the same part.
#[test]
fn castellated_boundary_distance_and_sibling_pad_rules() {
    // At exactly drill_nm / 2 (0.4 mm inside the left edge), all 10 castellated holes pass.
    let at_limit = place_castellated_board(&castellated_module_item(true, Some(5_000_000)), 400_000);
    let report = at_limit.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(json!(design_check_job_report(&at_limit, &json!({}))), report);

    // 1 nm past half the drill diameter (0.400001 mm inside) reports all 10 as not on the edge.
    // Split pad 1 into two copper groups without adding another physical hole.
    let opposite =
        crate::board::padstack::LandGeometry { width_nm: 1_300_000, height_nm: 1_300_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
    let past_limit = place_castellated_board(&module_item_with_lands(true, Some(5_000_000), Some(opposite)), 400_001);
    let report = past_limit.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 10, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{report}");
    for violation in report["violations"].as_array().unwrap() {
        if violation["kind"] == "outside_board" {
            assert!(violation["message"].as_str().unwrap().contains("not on the board edge"), "{violation}");
        }
    }
    // Force the two copper groups of pad 1 into separate outline batches.
    let mut job = past_limit.design_check_job(&json!({})).unwrap();
    assert!((0..2048).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), report);

    // Centered on the right edge (x = 20 mm, where half-open ray-casting returns false) also passes.
    let right_edge = place_castellated_board(&castellated_module_item(true, None), 20_000_000);
    let report = right_edge.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(json!(design_check_job_report(&right_edge, &json!({}))), report);

    // Centered outside the board at x = -drill_nm / 2 (hole spans [-0.8, 0] mm, zero board overlap)
    // reports all 10 castellated holes as outside the board outline.
    let tangent_outside = place_castellated_board(&castellated_module_item(true, None), -400_000);
    let report = tangent_outside.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 10, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{report}");
    for violation in report["violations"].as_array().unwrap() {
        if violation["kind"] == "outside_board" {
            assert!(violation["message"].as_str().unwrap().contains("outside the Board Outline"), "{violation}");
        }
    }
    assert_eq!(json!(design_check_job_report(&tangent_outside, &json!({}))), report);

    // A castellated pad centered outside a convex corner at (-282_842, -282_842) (hypot < 400_000 nm
    // from (0, 0) but hole center off-board) is reported as outside the board outline.
    let corner_item = {
        use crate::authoring::{Action, Item, Kind, Primitive};
        let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        editor.execute(editor.revision(), Action::Delete { objects: vec![1, 2] }).unwrap();
        for pad in [
            RectPad {
                number: "1".into(),
                center: Point { x_nm: 0, y_nm: 0 },
                width_nm: 1_500_000,
                height_nm: 1_500_000,
                rotation: 0,
                shape: PadShape::Circle,
                copper: CopperBinding::AllCopper,
                corner_radius_nm: 0,
                drill_nm: Some(800_000),
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
                castellated: true,
            },
            RectPad {
                number: "2".into(),
                center: Point { x_nm: 10_000_000, y_nm: 10_000_000 },
                width_nm: 800_000,
                height_nm: 800_000,
                rotation: 0,
                shape: PadShape::Rectangle,
                copper: CopperBinding::ComponentSide,
                corner_radius_nm: 0,
                drill_nm: None,
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
                castellated: false,
            },
        ] {
            editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
        }
        editor.snapshot().as_ref().clone()
    };
    let outside_corner = place_castellated_board_at(&corner_item, -282_842, -282_842);
    let report = outside_corner.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 1, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{report}");
    let hit = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "outside_board").unwrap();
    assert!(hit["items"][0].as_str().unwrap().ends_with(":1"), "{hit}");
    assert!(hit["message"].as_str().unwrap().contains("outside the Board Outline"), "{hit}");
    assert_eq!(json!(design_check_job_report(&outside_corner, &json!({}))), report);

    // Far outside the board also reports all 10 castellated holes as outside the board outline.
    let off_board = place_castellated_board(&castellated_module_item(true, None), -2_000_000);
    let report = off_board.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 10, "{report}");
    assert_eq!(json!(design_check_job_report(&off_board, &json!({}))), report);

    // A non-castellated sibling pad too close to the edge (0.5 mm center, 0.8 mm wide -> 0.1 mm gap < 0.3 mm)
    // is still reported as `edge_clearance` while the 10 castellated pads remain exempt.
    let sibling_near = place_castellated_board(&castellated_module_item(true, Some(500_000)), 0);
    let report = sibling_near.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 1, "{report}");
    let edge_hit = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "edge_clearance").unwrap();
    assert!(edge_hit["items"][0].as_str().unwrap().ends_with(":11"), "{edge_hit}");
    assert_eq!(json!(design_check_job_report(&sibling_near, &json!({}))), report);
}

/// Validation refuses `castellated: true` on non-plated holes, SMD pads, plated slots, wrong
/// footprint formats, and board-local pad overrides without altering session state.
#[test]
fn castellated_validation_format_and_board_override_refusals() {
    let mut valid_value = castellated_module_item(true, None).export_native().unwrap();
    assert!(read_saved(&serde_json::to_vec(&valid_value).unwrap()).is_ok());

    // The schema and the loader require omission, not explicit false, on ordinary siblings.
    let mut mixed = valid_value.clone();
    mixed["pads"][1].as_object_mut().unwrap().remove("castellated");
    assert!(read_saved(&serde_json::to_vec(&mixed).unwrap()).is_ok());
    mixed["pads"][1]["castellated"] = json!(false);
    assert!(read_saved(&serde_json::to_vec(&mixed).unwrap()).unwrap_err().contains("omit castellated"));

    // Wrong format with castellated pad.
    for wrong in [ORIENTATION_FORMAT, PADSTACK_FORMAT, LAYER_PADSTACK_FORMAT, ASSEMBLY_LABEL_FORMAT, CURRENT_FORMAT, FILLED_SILK_FORMAT] {
        let mut bad = valid_value.clone();
        bad["format"] = json!(wrong);
        let err = read_saved(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert!(err.contains("castellated"), "format {wrong} must reject castellated pad: {err}");
    }

    // Footprints without castellated pads stay in format 22 (or 23 with filled silkscreen)
    // and format 24 without a castellated pad is refused.
    let mut no_cast = castellated_module_item(false, None).export_native().unwrap();
    assert_eq!(no_cast["format"], CURRENT_FORMAT);
    assert!(read_saved(&serde_json::to_vec(&no_cast).unwrap()).is_ok());
    no_cast["format"] = json!(CASTELLATED_FORMAT);
    let err = read_saved(&serde_json::to_vec(&no_cast).unwrap()).unwrap_err();
    assert!(err.contains("requires a castellated pad"), "{err}");

    // Format 24 also allows filled silkscreen artwork alongside castellated pads.
    let mut cast_and_fill = (*read_saved(&serde_json::to_vec(&valid_value).unwrap()).unwrap()).clone();
    cast_and_fill.artwork.push(pin_one_mark(crate::library_graphics::Fill::Solid));
    assert_eq!(write_format(&cast_and_fill.pads, &cast_and_fill.artwork), CASTELLATED_FORMAT);
    let saved = write_saved(&cast_and_fill).unwrap();
    assert_eq!(*read_saved(&saved).unwrap(), cast_and_fill);
    cast_and_fill.pads.iter_mut().for_each(|pad| pad.castellated = false);
    assert_eq!(write_format(&cast_and_fill.pads, &cast_and_fill.artwork), FILLED_SILK_FORMAT);
    let stale_err = write_saved(&cast_and_fill).unwrap_err();
    assert!(stale_err.contains("requires a castellated pad") && stale_err.contains(FILLED_SILK_FORMAT), "{stale_err}");

    // SMD pad marked castellated.
    let mut smd = valid_value.clone();
    smd["pads"][0]["copper"] = json!("component_side");
    smd["pads"][0].as_object_mut().unwrap().remove("drill_nm");
    let smd_err = read_saved(&serde_json::to_vec(&smd).unwrap()).unwrap_err();
    assert!(smd_err.contains("rectangle geometry"), "{smd_err}");

    // Plated slot marked castellated.
    let mut slot = valid_value.clone();
    slot["pads"][0].as_object_mut().unwrap().remove("drill_nm");
    slot["pads"][0]["plated_slot"] = json!({"width_nm": 400_000, "length_nm": 800_000, "rotation_mdeg": 0});
    let slot_err = read_saved(&serde_json::to_vec(&slot).unwrap()).unwrap_err();
    assert!(slot_err.contains("rectangle geometry"), "{slot_err}");

    // Non-plated hole with castellated field.
    valid_value["non_plated_holes"] = json!([{"center": {"x_nm": 5_000_000, "y_nm": 5_000_000}, "diameter_nm": 1_000_000, "castellated": true}]);
    let npth_err = read_saved(&serde_json::to_vec(&valid_value).unwrap()).unwrap_err();
    assert!(npth_err.contains("unknown field `castellated`"), "{npth_err}");

    for pinned in [false, true] {
        let mut s = place_castellated_board(&castellated_module_item(pinned, None), 0);
        let history = (s.revision(), s.undo.len(), s.redo.len());
        let before_snapshot = s.snapshot().unwrap();
        let project = s.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let footprint_id = view.footprints().next().unwrap().id;
        let mut replacement = view.pad_properties(&footprint_id, "2").unwrap().default.clone();
        replacement.castellated = !pinned;
        let err = s
            .apply(
                "pcb.set_pad_properties",
                &json!({"footprint": footprint_id, "pad": "2", "properties": replacement, "expected_revision": history.0}),
            )
            .unwrap_err();
        assert!(matches!(err, crate::CommandError::InvalidParams(ref reason) if reason.contains("do not support castellated pads")), "{err:?}");
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before_snapshot));
    }
}

/// Castellated pads combine cleanly with format 22 courtyard height bands and `courtyard_required`,
/// support zero-copper plated barrels, and respect curved (arc) closed board outlines.
#[test]
fn castellated_arc_outline_zero_copper_barrel_and_height_metadata() {
    use crate::authoring::{Action, Item, Kind, Primitive};
    use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack};

    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::Delete { objects: vec![1, 2] }).unwrap();
    let barrel_only_stack = Box::new(PadStack {
        copper: vec![
            CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted },
            CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted },
        ],
        ..PadStack::default()
    });
    for pad in [
        RectPad {
            number: "1".into(),
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm: 1_500_000,
            height_nm: 1_500_000,
            rotation: 0,
            shape: PadShape::Circle,
            copper: CopperBinding::AllCopper,
            corner_radius_nm: 0,
            drill_nm: Some(800_000),
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: Some(barrel_only_stack),
            process: None,
            castellated: true,
        },
        RectPad {
            number: "2".into(),
            center: Point { x_nm: -5_000_000, y_nm: 0 },
            width_nm: 800_000,
            height_nm: 800_000,
            rotation: 0,
            shape: PadShape::Rectangle,
            copper: CopperBinding::ComponentSide,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
            castellated: false,
        },
    ] {
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    }
    editor
        .execute(
            editor.revision(),
            Action::Insert { primitive: Primitive::Artwork { artwork: banded(GraphicPurpose::Courtyard, 1_000_000, Some(0), Some(1_200_000)) } },
        )
        .unwrap();
    let mut item = editor.snapshot().as_ref().clone();
    item.courtyard_required = true;
    assert_eq!(item.format(), "pcbcraft-library-item/17");
    let encoded = item.encode().unwrap();
    assert_eq!(Item::decode(&encoded).unwrap(), item);
    let native = item.export_native().unwrap();
    assert_eq!(native["format"], CASTELLATED_FORMAT);
    assert_eq!(native["courtyard_required"], true);
    assert_eq!(native["pads"][0]["castellated"], true);

    let place_on_circle = |x_nm: i64| {
        let definition = item.footprint().unwrap();
        let mut s = session();
        let manifest =
            json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Arc castellated fixture","license":definition.license})
                .to_string();
        let native_text = item.export_native().unwrap().to_string();
        let docs = json!({"library.json":manifest,"footprints/module.json":native_text});
        s.execute("library.load_source", &json!({"source":"arc-cast-fixture","documents":docs})).unwrap();
        symbol(&mut s, "resistor");
        let component = s.project().unwrap().components().next().unwrap().id();
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
        s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let project = s.project().unwrap();
        let outline_layer = project
            .board_view(project.board_target().unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        s.apply(
            crate::ADD_DRAWING,
            &json!({
                "layer": outline_layer,
                "closed": true,
                "points": [{"x_nm": 0, "y_nm": -10_000_000}, {"x_nm": 0, "y_nm": 10_000_000}],
                "arcs": [
                    {"edge": 0, "center": {"x_nm": 0, "y_nm": 0}, "direction": "clockwise"},
                    {"edge": 1, "center": {"x_nm": 0, "y_nm": 0}, "direction": "clockwise"}
                ],
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
        s
    };

    // Centered directly on the circular arc outline at (10 mm, 0): 0 outline findings.
    let on_arc = place_on_circle(10_000_000);
    let report = on_arc.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(report["counts"]["edge_clearance"].as_u64().unwrap_or(0), 0, "{report}");
    assert_eq!(json!(design_check_job_report(&on_arc, &json!({}))), report);

    // Inside by drill_nm / 2 + 1 nm: reported as not on the board edge.
    let too_far_in = place_on_circle(9_599_999);
    let report = too_far_in.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 1, "{report}");
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "outside_board" && v["message"].as_str().unwrap().contains("not on the board edge")),
        "{report}"
    );
    assert_eq!(json!(design_check_job_report(&too_far_in, &json!({}))), report);

    // Outside by 1 nm: reported as outside the Board Outline.
    let outside = place_on_circle(10_000_001);
    let report = outside.check_design(&json!({})).unwrap();
    assert_eq!(report["counts"]["outside_board"].as_u64().unwrap_or(0), 1, "{report}");
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "outside_board" && v["message"].as_str().unwrap().contains("outside the Board Outline")),
        "{report}"
    );
    assert_eq!(json!(design_check_job_report(&outside, &json!({}))), report);
}

/// A small original pin-1 triangle beside SOT-23 pad 1, as closed silkscreen artwork.
fn pin_one_mark(fill: crate::library_graphics::Fill) -> Artwork {
    use crate::library_graphics::{Geometry, Graphic};
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let points = vec![point(-1_700_000, -1_500_000), point(-1_100_000, -1_500_000), point(-1_700_000, -900_000)];
    Artwork::new(GraphicPurpose::Silkscreen, Graphic { geometry: Geometry::Polyline { points, closed: true }, stroke_nm: 120_000, fill })
}

/// Filled silkscreen needs format 23, which only a footprint with a fill writes: a footprint
/// without one keeps writing format 22 byte for byte, and the fill reads back exactly.
#[test]
fn filled_silkscreen_artwork_needs_and_keeps_format_23() {
    use crate::library_graphics::{Fill, Geometry, Graphic};
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut outlined = (*basic_components("sot23").unwrap()).clone();
    outlined.format = CURRENT_FORMAT.into();
    outlined.artwork.push(pin_one_mark(Fill::None));
    assert_eq!(write_format(&outlined.pads, &outlined.artwork), CURRENT_FORMAT);
    let unfilled = write_saved(&outlined).unwrap();
    assert_eq!(write_saved(&read_saved(&unfilled).unwrap()).unwrap(), unfilled, "an unfilled format 22 footprint keeps its bytes");

    let mut filled = outlined.clone();
    filled.artwork[0].graphic.fill = Fill::Solid;
    assert_eq!(filled.validate().unwrap_err(), format!("filled silkscreen artwork requires footprint format {FILLED_SILK_FORMAT}"));
    filled.format = write_format(&filled.pads, &filled.artwork).into();
    assert_eq!(filled.format, FILLED_SILK_FORMAT);
    filled.validate().unwrap();
    let bytes = write_saved(&filled).unwrap();
    let reopened = read_saved(&bytes).unwrap();
    assert_eq!(*reopened, filled);
    assert_eq!(write_saved(&reopened).unwrap(), bytes);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!((value["format"].as_str(), value["artwork"][0]["graphic"]["fill"].as_str()), (Some(FILLED_SILK_FORMAT), Some("solid")));
    let (before, after) = (String::from_utf8(unfilled).unwrap(), String::from_utf8(bytes).unwrap());
    let changed: Vec<_> = before.lines().zip(after.lines()).filter(|(a, b)| a != b).collect();
    assert_eq!(changed.len(), 2, "only the format and the fill lines change: {changed:?}");

    let mut stale = outlined.clone();
    stale.format = FILLED_SILK_FORMAT.into();
    assert!(write_saved(&stale).unwrap_err().contains("requires filled silkscreen artwork"));
    for format in [ORIENTATION_FORMAT, USER_ARTWORK_FORMAT, WINDOWED_PASTE_FORMAT, ASSEMBLY_LABEL_FORMAT, CURRENT_FORMAT] {
        let mut historical = filled.clone();
        historical.format = format.into();
        assert!(read_saved(&serde_json::to_vec(&historical).unwrap()).unwrap_err().contains(FILLED_SILK_FORMAT), "{format}");
    }

    // Format 23 keeps the courtyard heights and requirement that format 22 introduced.
    let mut banded_fill = filled.clone();
    banded_fill.artwork.push(banded(GraphicPurpose::Courtyard, 2_500_000, Some(0), Some(1_200_000)));
    banded_fill.courtyard_required = true;
    let bytes = write_saved(&banded_fill).unwrap();
    assert_eq!(*read_saved(&bytes).unwrap(), banded_fill);

    // A rectangle and a circle fill too, and a zero stroke is a fill without an outline.
    for geometry in [
        Geometry::Rectangle { min: point(-500_000, 1_800_000), max: point(500_000, 2_200_000) },
        Geometry::Circle { center: point(0, -2_000_000), radius_nm: 300_000 },
    ] {
        let mut shape = filled.clone();
        shape.artwork[0].graphic = Graphic { geometry, stroke_nm: 0, fill: Fill::Solid };
        shape.validate().unwrap();
        assert!(shape.artwork[0].graphic.paths().iter().all(|path| !shape.artwork[0].fill_triangles(path).is_empty()));
        shape.artwork[0].graphic.fill = Fill::None;
        shape.format = CURRENT_FORMAT.into();
        assert_eq!(shape.validate().unwrap_err(), "Artwork without a fill needs a stroke width above zero");
    }
}

/// Fill on anything but a closed silkscreen shape is refused with the actual reason, in either
/// write format, rather than with the generic definition message.
#[test]
fn footprint_fill_refusals_name_the_actual_reason() {
    use crate::library_graphics::{Fill, Geometry};
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut base = (*basic_components("sot23").unwrap()).clone();
    base.artwork.push(pin_one_mark(Fill::Solid));
    let cases = [
        (GraphicPurpose::Fabrication, None, Fill::Solid, format!("{FILL_REFUSAL}; this is a closed fabrication polyline")),
        (GraphicPurpose::Courtyard, None, Fill::Solid, format!("{FILL_REFUSAL}; this is a closed courtyard polyline")),
        (
            GraphicPurpose::Silkscreen,
            Some(Geometry::Polyline { points: vec![point(0, 0), point(500_000, 0), point(0, 500_000)], closed: false }),
            Fill::Solid,
            format!("{FILL_REFUSAL}; this is an open silkscreen polyline"),
        ),
        (
            GraphicPurpose::Silkscreen,
            Some(Geometry::Line { from: point(0, 0), to: point(500_000, 0) }),
            Fill::Solid,
            format!("{FILL_REFUSAL}; this is a silkscreen line"),
        ),
        (GraphicPurpose::Silkscreen, None, Fill::Background, format!("{FILL_REFUSAL}, and only with solid fill")),
        (
            GraphicPurpose::Silkscreen,
            Some(Geometry::Polyline {
                points: vec![point(0, 0), point(1_000_000, 1_000_000), point(1_000_000, 0), point(0, 1_000_000)],
                closed: true,
            }),
            Fill::Solid,
            "Filled silkscreen artwork needs an outline that does not cross itself".into(),
        ),
    ];
    for (purpose, geometry, fill, expected) in cases {
        for format in [CURRENT_FORMAT, FILLED_SILK_FORMAT] {
            let mut definition = base.clone();
            definition.format = format.into();
            let artwork = &mut definition.artwork[0];
            artwork.purpose = purpose;
            artwork.graphic.fill = fill;
            if let Some(geometry) = geometry.clone() {
                artwork.graphic.geometry = geometry;
            }
            assert_eq!(definition.validate().unwrap_err(), expected, "{format}");
        }
    }
}
