use super::*;
use crate::{
    Session,
    board::land_pattern::{
        deviation::check_footprint,
        generate::{FootprintRequest, generate, generate_from_preset},
    },
    library::sources::{GENERATE_LAND_PATTERN_FOOTPRINT, LAND_PATTERN_PRESETS},
};

const CHIP_FILE: &str = BUNDLED[0];
const GULL_WING_FILE: &str = BUNDLED[1];

fn footprint() -> FootprintRequest {
    FootprintRequest { id: "r-test".into(), name: "R test".into(), body_length: None, reference_prefix: Some("R".into()), default_value: None }
}

fn request(id: &str) -> PresetRequest {
    PresetRequest { id: id.into(), density: DensityLevel::B, fabrication_tolerance_nm: 100_000, placement_tolerance_nm: 50_000 }
}

/// The bundled chip file with one edit applied to its first preset.
fn edited(edit: impl FnOnce(&mut Value)) -> Result<Vec<Preset>, String> {
    edited_file(CHIP_FILE, edit)
}

/// A bundled file with one edit applied to its first preset.
fn edited_file(text: &str, edit: impl FnOnce(&mut Value)) -> Result<Vec<Preset>, String> {
    let mut file: Value = serde_json::from_str(text).unwrap();
    edit(&mut file["presets"][0]);
    parse(&file.to_string())
}

/// The bundled chip limits against the data sheets' own notation: nominal length and width with their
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
    let presets = parse(CHIP_FILE).unwrap();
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

/// The bundled gull-wing limits against the package drawings, in micrometers: lead span, foot
/// length, lead width, body width and body length. The SOIC-16 drawing gives its span and body as
/// basic dimensions, so those limits are the basic size plus and minus the profile tolerance.
#[test]
fn bundled_gull_wing_presets_match_the_package_drawings() {
    let um = |(min, max): (i64, i64)| Limits { min_nm: min * 1_000, max_nm: max * 1_000 };
    let basic = |size: i64, profile: i64| (size - profile, size + profile);
    let (span, body, tssop_foot, tssop_span) = ((5_800, 6_200), (3_800, 4_000), (500, 750), (6_200, 6_600));
    let soic_lead = (310, 510);
    let tssop_body = (4_300, 4_500);
    let expected = [
        ("soic-8", 8, 1_270, [(5_800, 6_190), (410, 1_270), soic_lead, (3_810, 3_980), (4_810, 5_000)], 54, "D0008A, 4214825/C"),
        ("soic-14", 14, 1_270, [span, (400, 1_270), soic_lead, body, (8_550, 8_750)], 35, "D0014A, 4220718/A"),
        (
            "soic-16",
            16,
            1_270,
            [basic(6_000, 200), (400, 1_250), (350, 490), basic(3_900, 100), basic(9_900, 100)],
            1,
            "Case 751B; limits of E, E1 and D calculated from BSC and the profile tolerances bbb and aaa",
        ),
        ("soic-16-wide", 16, 1_270, [(9_970, 10_630), (400, 1_270), soic_lead, (7_400, 7_600), (10_100, 10_500)], 31, "DW0016A, 4220721/A"),
        ("tssop-14", 14, 650, [tssop_span, tssop_foot, (170, 300), tssop_body, (4_900, 5_100)], 32, "PW0014A, 4220202/B"),
        ("tssop-16", 16, 650, [tssop_span, tssop_foot, (170, 300), tssop_body, (4_900, 5_100)], 37, "PW0016A, 4220204/B"),
        ("tssop-20", 20, 650, [tssop_span, tssop_foot, (190, 300), tssop_body, (6_400, 6_600)], 22, "PW0020A, 4220206/A"),
        ("sot-23-6", 6, 950, [(2_500, 3_100), (200, 600), (200, 500), (1_300, 1_800), (2_700, 3_000)], 1, "Case 527AJ"),
        ("tsop-6", 6, 950, [(2_500, 3_000), (200, 600), (250, 500), (1_300, 1_700), (2_900, 3_100)], 1, "Case 318G"),
    ];
    let documents = [
        ("LM358 data sheet, SLOS068AB", "October 2024"),
        ("SN74HC00 data sheet, SCLS181H", "August 2021"),
        ("Mechanical case outline 98ASB42566B", "Issue M, 18 October 2024"),
        ("SN74HC595 data sheet, SCLS041J", "October 2021"),
        ("SN74HC00 data sheet, SCLS181H", "August 2021"),
        ("SN74HC595 data sheet, SCLS041J", "October 2021"),
        ("SN74HC245 data sheet, SCLS131F", "August 2022"),
        ("Mechanical case outline 98AON34321E", "Issue B, 29 February 2012"),
        ("Mechanical case outline 98ASB14888C", "Issue W, 26 February 2024"),
    ];
    let presets = parse(GULL_WING_FILE).unwrap();
    assert_eq!(presets.len(), expected.len());
    let sources: Vec<_> = presets.iter().map(|preset| (preset.source.document.as_str(), preset.source.edition.as_str())).collect();
    assert_eq!(sources, documents);
    for (preset, (id, pins, pitch_um, limits, page, drawing)) in presets.iter().zip(expected) {
        assert_eq!((preset.id.as_str(), preset.revision, preset.license.as_str()), (id, 1, "MIT OR Apache-2.0"));
        let [lead_span, terminal_length, terminal_width, body_width, body_length] = limits.map(um);
        let dimensions = PackageDimensions {
            family: PackageFamily::GullWing,
            nominal_length_nm: None,
            lead_span,
            terminal_length,
            terminal_width,
            body_width: Some(body_width),
            body_length: Some(body_length),
            pitch_nm: Some(pitch_um * 1_000),
            pin_count: Some(pins),
        };
        assert_eq!(preset.dimensions, dimensions, "{id}");
        assert_eq!(preset.source.page, page, "{id}");
        assert!(preset.source.table.ends_with(drawing), "{id}: {}", preset.source.table);
        assert!(preset.name.starts_with(&id.to_uppercase().replace("-WIDE", " wide")), "{id}: {}", preset.name);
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
            let typed = generate(&input, &FootprintRequest { body_length: preset.dimensions.body_length, ..footprint() }).unwrap();
            assert_eq!(typed.pattern.lands.len(), preset.dimensions.pin_count.map_or(2, usize::from));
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
    assert_eq!([parse(CHIP_FILE).unwrap(), parse(GULL_WING_FILE).unwrap()].concat(), built_in().unwrap());
    let other_format = CHIP_FILE.replace(CHIP_FORMAT, "pcbcraft-land-pattern-presets/3");
    assert!(parse(&other_format).unwrap_err().starts_with("unsupported land pattern preset format"));
    // Format 2 covers chips too; format 1 has no gull-wing fields.
    assert_eq!(parse(&CHIP_FILE.replace(CHIP_FORMAT, FORMAT)).unwrap(), parse(CHIP_FILE).unwrap());
    let outdated = parse(&GULL_WING_FILE.replace(FORMAT, CHIP_FORMAT)).unwrap_err();
    assert!(outdated.contains("\"soic-8\"") && outdated.contains("describes chips only"), "{outdated}");
    assert_eq!(combine(&[CHIP_FILE, CHIP_FILE]).unwrap_err(), "land pattern preset \"chip-resistor-1005\" is listed in two files");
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

/// A gull-wing preset carries every package dimension a footprint needs, its leads must fit along
/// the body, and a chip takes none of the gull-wing fields.
#[test]
fn gull_wing_presets_need_complete_dimensions_that_fit_the_body() {
    for (field, message) in [
        ("pitch_nm", "needs a pitch"),
        ("pin_count", "needs a pin count"),
        ("body_width", "needs the input's body_width"),
        ("body_length", "needs a body_length"),
    ] {
        let error = edited_file(GULL_WING_FILE, |preset| drop(preset["dimensions"].as_object_mut().unwrap().remove(field))).unwrap_err();
        assert!(error.starts_with("land pattern preset \"soic-8\"") && error.contains(message), "{field}: {error}");
    }
    // Four leads at 1.27 mm are 4.32 mm long with the widest lead; the body may be exactly that.
    let with_length =
        |max_nm: i64| edited_file(GULL_WING_FILE, |preset| preset["dimensions"]["body_length"] = json!({"min_nm": 4_000_000, "max_nm": max_nm}));
    assert!(with_length(4_320_000).is_ok());
    assert!(with_length(4_319_999).unwrap_err().contains("a row of 4 leads is 4320000 nm long"));
    assert!(edited_file(GULL_WING_FILE, |preset| preset["dimensions"]["pin_count"] = json!(14)).unwrap_err().contains("a row of 7 leads"));
    for (field, value) in [
        ("pitch_nm", json!(650_000)),
        ("pin_count", json!(2)),
        ("body_width", json!({"min_nm": 1, "max_nm": 2})),
        ("body_length", json!({"min_nm": 1, "max_nm": 2})),
    ] {
        let error = edited(|preset| preset["dimensions"][field] = value).unwrap_err();
        assert!(error.contains("takes no"), "{field}: {error}");
    }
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
    let file = |text: &str| serde_json::from_str::<Value>(text).unwrap()["presets"].as_array().unwrap().clone();
    let presets = [file(CHIP_FILE), file(GULL_WING_FILE)].concat();
    assert_eq!(listed, json!({"format": FORMAT, "presets": presets}));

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
    // A gull-wing preset brings its body length; a second one would contradict it.
    let soic = json!({"id": "soic-8", "density": "b", "fabrication_tolerance_nm": 100_000, "placement_tolerance_nm": 50_000});
    refuse(json!({"preset": soic, "footprint": body}), "\"soic-8\" sets the body length; omit body_length");
    let reply = session.execute(GENERATE_LAND_PATTERN_FOOTPRINT, &json!({"preset": soic, "footprint": footprint})).unwrap();
    assert_eq!(reply["pattern"]["lands"].as_array().unwrap().len(), 8);
}
