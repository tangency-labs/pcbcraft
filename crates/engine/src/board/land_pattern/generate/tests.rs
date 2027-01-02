use super::*;
use crate::board::land_pattern::tests::{chip_0603, soic8};
use crate::board::land_pattern::{check_authoring_item, deviation::check_footprint};

fn limits(min_nm: i64, max_nm: i64) -> Limits {
    Limits { min_nm, max_nm }
}

/// A gull-wing request with the synthetic 4.8 to 5.0 mm body length of a 3.9 mm SOIC-8.
fn soic8_request() -> FootprintRequest {
    FootprintRequest {
        id: "soic-8-3-9x4-9mm-p1-27mm".into(),
        name: "SOIC-8_3.9x4.9mm_P1.27mm".into(),
        body_length: Some(limits(4_800_000, 5_000_000)),
        reference_prefix: None,
        default_value: None,
    }
}

fn chip_request() -> FootprintRequest {
    FootprintRequest {
        id: "r-0603-1608metric".into(),
        name: "R_0603_1608Metric".into(),
        body_length: None,
        reference_prefix: Some("R".into()),
        default_value: Some("10k".into()),
    }
}

fn input_json(input: &LandPatternInput) -> Value {
    serde_json::to_value(input).unwrap()
}

/// Graphics of one purpose in the generated draft.
fn rects(item: &Item, purpose: GraphicPurpose) -> Vec<GraphicRect> {
    item.objects
        .values()
        .filter_map(|object| match object {
            Primitive::Outline { graphic } if graphic.purpose == purpose => Some(graphic.clone()),
            _ => None,
        })
        .collect()
}

/// The item's silkscreen paths only; pads and technical rectangles are left out.
fn silk_paths(item: &Item) -> Vec<SilkPath> {
    item.objects
        .values()
        .filter_map(|object| match object {
            Primitive::Silkscreen { path } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// The generated pads are the computed lands: the deviation check of the same input finds
/// every land and reports no difference at all.
#[test]
fn generated_footprints_match_their_land_pattern_exactly() {
    for (input, request, pads) in [(soic8(), soic8_request(), 8), (chip_0603(), chip_request(), 2)] {
        let generated = generate(&input, &request).unwrap();
        assert!(!generated.saved);
        assert_eq!(generated.pattern, calculate(&input).unwrap());
        let check = check_footprint(&generated.item.footprint().unwrap(), &input, Some(0)).unwrap();
        assert_eq!(check.report.lands.len(), pads);
        assert!(check.report.missing.is_empty() && check.report.extra.is_empty(), "{:?}", check.report);
        assert_eq!(check.largest_deviation_nm, Some(0));
        assert_eq!(check.within_tolerance, Some(true));
        // The item handler used by the editor and MCP reaches the same result.
        let value = check_authoring_item(&generated.item, &input_json(&input), Some(&json!(0))).unwrap();
        assert_eq!(value["largest_deviation_nm"], 0);
    }
}

/// The draft is a complete, valid editor item that survives encoding and carries its identity.
#[test]
fn generated_item_round_trips_with_explicit_identity_and_metadata() {
    let generated = generate(&chip_0603(), &chip_request()).unwrap();
    let decoded = Item::decode(&generated.item.encode().unwrap()).unwrap();
    assert_eq!(decoded, generated.item);
    let definition = decoded.footprint().unwrap();
    assert_eq!((definition.id.as_str(), definition.name.as_str()), ("r-0603-1608metric", "R_0603_1608Metric"));
    assert_eq!((decoded.reference_prefix.as_str(), decoded.default_value.as_str()), ("R", "10k"));
    assert!(
        decoded.source.contains("IPC-7351 (February 2005) land pattern equations, table 3-5") && decoded.source.contains("level B"),
        "{}",
        decoded.source
    );

    let soic = generate(&soic8(), &soic8_request()).unwrap().item;
    assert_eq!(
        soic.source,
        "Generated from IPC-7351B land pattern equations, IPC-7351 (February 2005) table 3-2, density level B; values before round-off"
    );
    assert_eq!((soic.reference_prefix.as_str(), soic.default_value.as_str()), ("U", "SOIC-8_3.9x4.9mm_P1.27mm"));
}

/// The fabrication outline is the nominal body; the courtyard encloses lands and maximum body
/// plus the table's excess (0.25 mm at level B for Table 3-3 and 3-5).
#[test]
fn outlines_follow_the_body_and_the_courtyard_excess() {
    let generated = generate(&soic8(), &soic8_request()).unwrap();
    let fabrication = rects(&generated.item, GraphicPurpose::Fabrication);
    assert_eq!(fabrication.len(), 1);
    assert_eq!((fabrication[0].width_nm, fabrication[0].height_nm), (3_900_000, 4_900_000));
    let courtyard = rects(&generated.item, GraphicPurpose::Courtyard);
    assert_eq!(courtyard.len(), 1);
    let land = &generated.pattern.lands[0];
    let excess = generated.pattern.goals.courtyard_excess_nm;
    assert_eq!(excess, 250_000);
    // Across the rows the lands reach farthest; along them the 5.0 mm maximum body does.
    assert_eq!(courtyard[0].width_nm, 2 * (land.center.x_nm.abs() + (land.width_nm + 1) / 2 + excess));
    assert_eq!(courtyard[0].height_nm, 2 * (2_500_000 + excess));

    let chip = generate(&chip_0603(), &chip_request()).unwrap();
    let fabrication = rects(&chip.item, GraphicPurpose::Fabrication);
    assert_eq!((fabrication[0].width_nm, fabrication[0].height_nm), (1_600_000, 800_000));
}

/// Silkscreen ink keeps the default pad clearance from every land, and only gull-wing parts get
/// the pin 1 bar, placed beyond land 1's outer end along the row.
#[test]
fn silkscreen_clears_the_lands_and_marks_pin_1() {
    let clearance = silkscreen::Settings::default().pad_clearance_nm;
    let half_stroke = silkscreen::Settings::default().stroke_width_nm / 2;
    for (input, request) in [(soic8(), soic8_request()), (LandPatternInput { pin_count: Some(14), ..soic8() }, soic8_request())] {
        let generated = generate(&input, &request).unwrap();
        let paths = silk_paths(&generated.item);
        assert_eq!(paths.len(), 3, "two body lines and the pin 1 bar");
        for path in &paths {
            for land in &generated.pattern.lands {
                let (x0, x1) = (land.center.x_nm - land.width_nm / 2, land.center.x_nm + land.width_nm / 2);
                let (y0, y1) = (land.center.y_nm - land.height_nm / 2, land.center.y_nm + land.height_nm / 2);
                // Straight horizontal segments: the gap is the larger of the axis gaps.
                let (a, b) = (path.points[0], path.points[1]);
                assert_eq!(a.y_nm, b.y_nm);
                let dx = (x0 - a.x_nm.max(b.x_nm)).max(a.x_nm.min(b.x_nm) - x1).max(0);
                let dy = (y0 - a.y_nm).max(a.y_nm - y1).max(0);
                assert!(dx.max(dy) - half_stroke >= clearance, "silk {path:?} is within {clearance} nm of land {}", land.number);
            }
        }
        let first = generated.pattern.lands.iter().find(|land| land.number == "1").unwrap();
        let bar = &paths[2];
        assert!(bar.points[0].y_nm < first.center.y_nm - first.height_nm / 2);
        assert_eq!((bar.points[0].x_nm + bar.points[1].x_nm) / 2, first.center.x_nm);
    }
    // A 0603 leaves too little room between its lands for a line, and chips have no pin 1.
    assert!(silk_paths(&generate(&chip_0603(), &chip_request()).unwrap().item).is_empty());
}

/// The command's reply feeds the existing publication path unchanged: preparing it for a new
/// library yields the native footprint document, and neither command touches the session.
#[test]
fn generated_reply_prepares_for_publication_without_changing_the_session() {
    use crate::{authoring::publishing::new_library, library::sources};
    let mut session = crate::Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = session.inspect();
    let params = json!({"input": input_json(&soic8()), "footprint": serde_json::to_value(soic8_request()).unwrap()});
    let reply = session.execute(sources::GENERATE_LAND_PATTERN_FOOTPRINT, &params).unwrap();
    assert_eq!(reply["saved"], false);
    assert_eq!(reply["standard_edition"], "IPC-7351B");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    let prepared = session.execute(sources::PREPARE_PUBLICATION, &json!({"item": reply["item"], "documents": {"library.json": manifest}})).unwrap();
    let documents = prepared.to_string();
    assert!(documents.contains("footprints/") && documents.contains("soic-8-3-9x4-9mm-p1-27mm"), "{prepared}");
    assert_eq!(session.inspect(), before);
    // A null optional field is refused before generation.
    let mut null_length = params.clone();
    null_length["footprint"]["body_length"] = Value::Null;
    assert!(session.execute(sources::GENERATE_LAND_PATTERN_FOOTPRINT, &null_length).is_err());
}

#[test]
fn requests_with_missing_or_foreign_body_fields_are_refused() {
    let no_length = FootprintRequest { body_length: None, ..soic8_request() };
    assert_eq!(generate(&soic8(), &no_length).unwrap_err(), "a gull-wing footprint needs a body_length");
    let no_width = LandPatternInput { body_width: None, terminal_length: limits(400_000, 1_270_000), ..soic8() };
    assert_eq!(generate(&no_width, &soic8_request()).unwrap_err(), "a gull-wing footprint needs the input's body_width");
    let chip_length = FootprintRequest { body_length: Some(limits(1_500_000, 1_700_000)), ..chip_request() };
    assert_eq!(generate(&chip_0603(), &chip_length).unwrap_err(), "a chip footprint takes no body_length: its body length is the lead span");
    let reversed = FootprintRequest { body_length: Some(limits(5_000_000, 4_800_000)), ..soic8_request() };
    assert_eq!(generate(&soic8(), &reversed).unwrap_err(), "body length minimum 5000000 nm exceeds its maximum 4800000 nm");
    let bad_id = FootprintRequest { id: "Not An ID".into(), ..chip_request() };
    assert!(generate(&chip_0603(), &bad_id).unwrap_err().starts_with("the generated footprint is invalid"));
    let long_prefix = FootprintRequest { reference_prefix: Some("ABCDE".into()), ..chip_request() };
    assert!(generate(&chip_0603(), &long_prefix).is_err());
}

#[test]
fn request_values_refuse_nulls_and_unknown_fields() {
    assert_eq!(
        validate_request_value(&json!({"id":"a","name":"A","body_length":null})).unwrap_err(),
        "body_length must not be null; omit optional fields instead"
    );
    assert!(validate_request_value(&json!({"id":"a","name":"A","rotation":90})).is_err());
    assert!(validate_request_value(&json!({"id":"a"})).is_err());
    let request = validate_request_value(&json!({"id":"a","name":"A"})).unwrap();
    assert_eq!(request, FootprintRequest { id: "a".into(), name: "A".into(), body_length: None, reference_prefix: None, default_value: None });
}

/// Integer-valued float bounds are accepted like integers; fractional nanometers are not.
#[test]
fn request_body_length_accepts_integral_floats_only() {
    let request = validate_request_value(&json!({"id":"a","name":"A","body_length":{"min_nm":4800000.0,"max_nm":5000000.0}})).unwrap();
    assert_eq!(request.body_length, Some(limits(4_800_000, 5_000_000)));
    assert!(validate_request_value(&json!({"id":"a","name":"A","body_length":{"min_nm":4800000.5,"max_nm":5000000}})).is_err());
    assert_eq!(validate_request_value(&json!({"id":"a","name":"A","body_length":4})).unwrap_err(), "body_length must be an object");
}

/// The native limits count UTF-8 bytes, so a short string of multibyte characters is refused
/// by field name; one that fits in the bytes is accepted.
#[test]
fn request_text_fields_respect_native_byte_limits() {
    assert_eq!(
        validate_request_value(&json!({"id":"a","name":"A","reference_prefix":"ΩΩΩ"})).unwrap_err(),
        "reference_prefix is 6 bytes in UTF-8; the native limit is 4"
    );
    assert_eq!(
        validate_request_value(&json!({"id":"a","name":"A","default_value":"é".repeat(200)})).unwrap_err(),
        "default_value is 400 bytes in UTF-8; the native limit is 256"
    );
    let fits = validate_request_value(&json!({"id":"a","name":"A","reference_prefix":"ΩΩ"})).unwrap();
    assert!(generate(&chip_0603(), &FootprintRequest { body_length: None, ..fits }).is_ok());
}

/// An invalid draft is refused with the decoder's own reason after the parameter shape, so a
/// client can see which pad is wrong (#1955).
#[test]
fn invalid_draft_refusals_name_the_decoder_reason() {
    use crate::library::{check::CHECK, sources};
    let mut session = crate::Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let params = json!({"input": input_json(&soic8()), "footprint": serde_json::to_value(soic8_request()).unwrap()});
    let reply = session.execute(sources::GENERATE_LAND_PATTERN_FOOTPRINT, &params).unwrap();
    assert!(session.execute(CHECK, &json!({"documents":{},"item":reply["item"]})).is_ok());
    let mut repeated = reply["item"].clone();
    repeated["objects"]["2"]["pad"]["number"] = json!("1");
    let mut zero = reply["item"].clone();
    zero["objects"]["1"]["pad"]["width_nm"] = json!(0);
    let shape = "`item` must contain a valid bounded native authoring item: ";
    for item in [repeated, zero] {
        for command in [CHECK, sources::PREPARE_PUBLICATION] {
            let message = session.execute(command, &json!({"documents":{},"item":item})).unwrap_err().to_string();
            assert!(message.starts_with(shape) && message.len() > shape.len() + 4, "{command}: {message}");
        }
    }
}
