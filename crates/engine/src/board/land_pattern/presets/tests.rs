use super::*;
use crate::{
    Session,
    board::land_pattern::{
        deviation::check_footprint,
        generate::{FootprintRequest, generate, generate_from_preset},
    },
    library::sources::{GENERATE_LAND_PATTERN_FOOTPRINT, LAND_PATTERN_PRESETS},
};

const BUNDLED: &str = include_str!("../../../../../../libraries/land-pattern-presets/chip.json");

fn footprint() -> FootprintRequest {
    FootprintRequest { id: "r-test".into(), name: "R test".into(), body_length: None, reference_prefix: Some("R".into()), default_value: None }
}

fn request(id: &str) -> PresetRequest {
    PresetRequest { id: id.into(), density: DensityLevel::B, fabrication_tolerance_nm: 100_000, placement_tolerance_nm: 50_000 }
}

/// The bundled file with one edit applied to its first preset.
fn edited(edit: impl FnOnce(&mut Value)) -> Result<Vec<Preset>, String> {
    let mut file: Value = serde_json::from_str(BUNDLED).unwrap();
    edit(&mut file["presets"][0]);
    parse(&file.to_string())
}

/// The bundled limits against the data sheets' own notation: nominal length and width with their
/// upper and lower tolerances, and the terminal's minimum and maximum, all in micrometers.
#[test]
fn bundled_presets_match_the_data_sheet_tables() {
    let um = |min: i64, max: i64| Limits { min_nm: min * 1_000, max_nm: max * 1_000 };
    let toleranced = |nominal: i64, plus: i64, minus: i64| um(nominal - minus, nominal + plus);
    let expected = [
        ("chip-resistor-1005", 1_000, toleranced(1_000, 50, 50), toleranced(500, 50, 50), toleranced(250, 50, 50), 7, "ERJ2G"),
        ("chip-resistor-1608", 1_600, toleranced(1_600, 150, 150), toleranced(800, 150, 50), toleranced(300, 150, 150), 7, "ERJ3G"),
        ("chip-resistor-2012", 2_000, toleranced(2_000, 200, 200), toleranced(1_250, 100, 100), toleranced(400, 200, 200), 7, "ERJ6G"),
        ("chip-resistor-3216", 3_200, toleranced(3_200, 50, 200), toleranced(1_600, 50, 150), toleranced(500, 200, 200), 43, "ERJP08"),
        ("chip-capacitor-1005", 1_000, toleranced(1_000, 100, 100), toleranced(500, 100, 100), um(150, 350), 3, "CB"),
        ("chip-capacitor-1608", 1_600, toleranced(1_600, 150, 150), toleranced(800, 150, 150), um(200, 600), 3, "DB"),
        ("chip-capacitor-2012", 2_000, toleranced(2_000, 200, 200), toleranced(1_250, 200, 200), um(250, 750), 3, "EA"),
        ("chip-capacitor-3216", 3_200, toleranced(3_200, 300, 300), toleranced(1_600, 200, 200), um(250, 750), 3, "FB"),
    ];
    let presets = built_in().unwrap();
    assert_eq!(presets.len(), expected.len());
    for (preset, (id, nominal_um, length, width, terminal, page, row)) in presets.iter().zip(expected) {
        assert_eq!((preset.id.as_str(), preset.revision, preset.license.as_str()), (id, 1, "MIT OR Apache-2.0"));
        let dimensions = preset.dimensions;
        assert_eq!((dimensions.family, dimensions.nominal_length_nm), (PackageFamily::Chip, Some(nominal_um * 1_000)), "{id}");
        assert_eq!((dimensions.lead_span, dimensions.terminal_width, dimensions.terminal_length), (length, width, terminal), "{id}");
        assert_eq!(preset.source.page, page, "{id}");
        assert!(preset.source.table.ends_with(row), "{id}: {}", preset.source.table);
    }
}

/// A preset only replaces typed dimensions: at every density it gives the pattern and drawing of
/// the same typed input, with no deviation, plus the preset's identity in the reply and source.
#[test]
fn every_preset_generates_the_footprint_of_its_typed_dimensions() {
    for preset in built_in().unwrap() {
        for density in [DensityLevel::A, DensityLevel::B, DensityLevel::C] {
            let input = preset.input(density, 100_000, 50_000);
            let from_preset = generate_from_preset(&PresetRequest { density, ..request(&preset.id) }, &footprint()).unwrap();
            let typed = generate(&input, &footprint()).unwrap();
            assert_eq!(from_preset.pattern, typed.pattern);
            assert_eq!(from_preset.item.objects, typed.item.objects);
            assert_eq!((from_preset.preset, typed.preset), (Some(preset.reference()), None));
            let source = &from_preset.item.source;
            assert!(source.starts_with(&typed.item.source), "{source}");
            assert!(source.contains(&format!("{} r{}", preset.id, preset.revision)) && source.contains(&preset.source.edition), "{source}");
            let check = check_footprint(&from_preset.item.footprint().unwrap(), &input, Some(0)).unwrap();
            assert_eq!((check.largest_deviation_nm, check.within_tolerance), (Some(0), Some(true)));
        }
    }
}

/// A preset file is refused as a whole for another format, a repeated or malformed ID, a missing
/// or empty source or license, an unknown field, or dimensions the calculator refuses.
#[test]
fn preset_files_refuse_wrong_formats_identities_sources_and_dimensions() {
    assert_eq!(parse(BUNDLED).unwrap(), built_in().unwrap());
    let other_format = BUNDLED.replace(FORMAT, "pcbcraft-land-pattern-presets/2");
    assert!(parse(&other_format).unwrap_err().starts_with("unsupported land pattern preset format"));
    assert_eq!(
        edited(|preset| preset["id"] = json!("chip-resistor-1608")).unwrap_err(),
        "land pattern preset \"chip-resistor-1608\" is listed twice"
    );
    for (edit, message) in [
        (("id", json!("Chip 0402")), "the ID must be"),
        (("revision", json!(0)), "start at 1"),
        (("license", json!(" ")), "license must be"),
        (("note", json!("x")), "unknown field `note`"),
    ] {
        let error = edited(|preset| preset[edit.0] = edit.1).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    assert!(edited(|preset| preset["source"]["document"] = json!("")).unwrap_err().contains("source document must be"));
    assert!(edited(|preset| drop(preset["source"].as_object_mut().unwrap().remove("edition"))).unwrap_err().contains("missing field `edition`"));
    // The calculator's own refusals apply: terminals that meet, and reversed limits.
    let meeting = edited(|preset| preset["dimensions"]["terminal_length"]["max_nm"] = json!(500_000)).unwrap_err();
    assert!(meeting.starts_with("land pattern preset \"chip-resistor-1005\": the terminals meet"), "{meeting}");
    assert!(edited(|preset| preset["dimensions"]["lead_span"]["min_nm"] = json!(1_100_000)).unwrap_err().contains("lead span minimum"));
}

/// A neighboring size code is refused, while a part slightly off its code and a reverse-geometry
/// chip, wider than it is long, are accepted.
#[test]
fn nominal_lengths_must_fit_the_measured_length() {
    let with = |nominal: i64, span: (i64, i64), width: (i64, i64)| {
        edited(|preset| {
            preset["dimensions"]["nominal_length_nm"] = json!(nominal);
            preset["dimensions"]["lead_span"] = json!({"min_nm": span.0, "max_nm": span.1});
            preset["dimensions"]["terminal_width"] = json!({"min_nm": width.0, "max_nm": width.1});
        })
    };
    let (measured, width) = ((1_450_000, 1_750_000), (750_000, 950_000));
    assert!(with(1_600_000, measured, width).is_ok());
    for wrong in [1_000_000, 2_000_000] {
        let error = with(wrong, measured, width).unwrap_err();
        assert!(error.contains(&format!("nominal_length_nm {wrong} does not fit")), "{error}");
    }
    assert!(with(1_600_000, (1_650_000, 1_850_000), width).is_ok());
    // The slack ends at a tenth of the nominal length.
    assert!(with(1_600_000, (1_760_000, 1_850_000), width).is_ok());
    assert!(with(1_600_000, (1_760_001, 1_850_000), width).is_err());
    assert!(with(800_000, (700_000, 900_000), (1_500_000, 1_700_000)).is_ok());
}

#[test]
fn commands_list_presets_and_take_exactly_one_dimension_source() {
    let mut session = Session::default();
    let listed = session.execute(LAND_PATTERN_PRESETS, &json!({})).unwrap();
    assert_eq!(listed, serde_json::from_str::<Value>(BUNDLED).unwrap());

    let preset = serde_json::to_value(request("chip-capacitor-1608")).unwrap();
    let input = serde_json::to_value(find("chip-capacitor-1608").unwrap().input(DensityLevel::B, 100_000, 50_000)).unwrap();
    let footprint = json!({"id": "c-0603", "name": "C 0603", "reference_prefix": "C"});
    let reply = session.execute(GENERATE_LAND_PATTERN_FOOTPRINT, &json!({"preset": preset, "footprint": footprint})).unwrap();
    assert_eq!(reply["preset"], json!({"id": "chip-capacitor-1608", "revision": 1, "name": "Chip capacitor 0603 (1608 metric)"}));
    assert_eq!((&reply["item"]["id"], &reply["saved"]), (&json!("c-0603"), &json!(false)));
    let typed = session.execute(GENERATE_LAND_PATTERN_FOOTPRINT, &json!({"input": input, "footprint": footprint})).unwrap();
    assert_eq!(typed["pattern"], reply["pattern"]);
    assert!(typed.get("preset").is_none());

    // Integer-valued JSON floats are accepted like integers, as in `input`.
    let mut floats = preset.clone();
    floats["fabrication_tolerance_nm"] = json!(100_000.0);
    let from_floats = session.execute(GENERATE_LAND_PATTERN_FOOTPRINT, &json!({"preset": floats, "footprint": footprint})).unwrap();
    assert_eq!(from_floats, reply);

    let mut refuse = |params: Value, message: &str| {
        let error = session.execute(GENERATE_LAND_PATTERN_FOOTPRINT, &params).unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
    };
    refuse(json!({"footprint": footprint}), "provide exactly one of `input` and `preset`");
    refuse(json!({"input": input, "preset": preset, "footprint": footprint}), "provide exactly one of `input` and `preset`");
    let with = |key: &str, value: Value| {
        let mut changed = preset.clone();
        changed[key] = value;
        json!({"preset": changed, "footprint": footprint})
    };
    refuse(with("id", json!("chip-capacitor-9999")), "unknown land pattern preset \"chip-capacitor-9999\"");
    refuse(with("lead_span", json!({"min_nm": 1, "max_nm": 2})), "unknown field `lead_span`");
    refuse(with("placement_tolerance_nm", json!(-1)), "placement_tolerance_nm must be between");
    refuse(with("density", Value::Null), "`preset`");
    // Serde alone would read a single-key object as the density it names.
    refuse(with("density", json!({"b": null})), "density must be a string");
    let mut body = footprint.clone();
    body["body_length"] = json!({"min_nm": 1, "max_nm": 2});
    refuse(json!({"preset": preset, "footprint": body}), "takes no body_length");
}
