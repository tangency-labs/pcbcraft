use super::super::tests::{chip_0603, soic8};
use super::super::{GOALS_EDITION, Land, calculate};
use super::*;
use crate::authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession};
use crate::board::definition::{PadShape, basic_components, read_saved};
use crate::library::sources;
use crate::schematic::Point;
use crate::{CommandError, Session, SessionScope};
use serde_json::{Value, json};

/// One synthetic surface pad in the saved footprint encoding.
fn pad(number: &str, x_nm: i64, y_nm: i64, width_nm: i64, height_nm: i64, rotation: u16) -> Value {
    json!({
        "number": number,
        "center": { "x_nm": x_nm, "y_nm": y_nm },
        "width_nm": width_nm,
        "height_nm": height_nm,
        "rotation": rotation,
        "shape": "rectangle",
        "copper": "component_side"
    })
}

/// A synthetic footprint read through the same loader as saved library definitions.
fn fixture(pads: Vec<Value>) -> std::sync::Arc<FootprintDefinition> {
    let document = json!({
        "format": "pcbcraft-footprint/1",
        "library": "deviation-fixture",
        "id": "two-lands",
        "revision": 1,
        "name": "Synthetic deviation fixture",
        "license": "MIT OR Apache-2.0",
        "source": { "kind": "original", "reference": "test fixture", "locator": "land_pattern deviation tests" },
        "pads": pads,
        "graphics": []
    });
    read_saved(&serde_json::to_vec(&document).unwrap()).unwrap()
}

/// Expected deviation of a land, written as existing minus computed.
fn expected(number: &str, center_x_nm: i64, center_y_nm: i64, width_nm: i64, height_nm: i64) -> LandDeviation {
    LandDeviation { number: number.into(), center_x_nm, center_y_nm, width_nm, height_nm }
}

/// Done test: a two-land fixture edited through the shared authoring command reports the
/// known offsets from the computed level B 0603 lands. Both quarter-turns put the pad height
/// along local X. The footprint stores pad 2 first to test matching by number.
#[test]
fn fixture_footprint_reports_per_land_deviation() -> Result<(), Box<dyn std::error::Error>> {
    let pattern = calculate(&chip_0603())?;
    let [left, right]: [&Land; 2] = [&pattern.lands[0], &pattern.lands[1]];
    let surface_pad = |number: &str, center, width_nm, height_nm, rotation| Primitive::Pad {
        pad: RectPad {
            number: number.into(),
            center,
            width_nm,
            height_nm,
            rotation,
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
            finished_hole: None,
        },
    };
    let mut editor = AuthoringSession::new(Item::new(Kind::Footprint)?, false)?;
    for rotation in [90, 270] {
        let primitives = [
            (1, surface_pad("2", right.center, right.height_nm + 10_000, right.width_nm - 60_000, rotation)),
            (2, surface_pad("1", Point { x_nm: left.center.x_nm - 20_000, y_nm: 5_000 }, left.width_nm + 30_000, left.height_nm - 40_000, 0)),
        ]
        .into_iter()
        .collect();
        editor.execute(editor.revision(), Action::ReplaceMany { primitives })?;
        let footprint = editor.snapshot().footprint()?;
        assert_eq!(footprint.pads.iter().map(|pad| pad.number.as_str()).collect::<Vec<_>>(), ["2", "1"]);
        let report = deviation(&footprint, &pattern)?;
        assert_eq!(report.lands, vec![expected("1", -20_000, 5_000, 30_000, -40_000), expected("2", 0, 0, -60_000, 10_000)]);
        assert!(report.missing.is_empty() && report.extra.is_empty());
        assert_eq!(report.lands[0].largest_nm(), 40_000);
        assert!(report.within(60_000));
        assert!(!report.within(59_999));
    }
    Ok(())
}

/// The built-in SOIC-8 against the computed level B lands of `soic8()`: computed lands sit at
/// X = ±2.473408 mm, 1.968515 mm long and 0.599129 mm wide (see the calculator's done test), so
/// the 1.55 × 0.60 mm lands at X = ±2.70 mm lie 0.226592 mm further out, 0.418515 mm shorter and
/// 0.000871 mm wider.
#[test]
fn built_in_soic8_reports_its_difference_from_level_b() {
    let report = deviation(&basic_components("soic8").unwrap(), &calculate(&soic8()).unwrap()).unwrap();
    assert_eq!(report.lands.len(), 8);
    for land in &report.lands {
        let outward = if land.number.parse::<u8>().unwrap() <= 4 { -226_592 } else { 226_592 };
        assert_eq!(land, &expected(&land.number, outward, 0, -418_515, 871));
    }
    assert!(report.missing.is_empty() && report.extra.is_empty());
}

/// The built-in 0603 resistor against the computed level B 0603 chip lands (X = ±0.753997,
/// 0.921135 × 0.929129 mm).
#[test]
fn built_in_resistor_0603_reports_its_difference_from_level_b() {
    let report = deviation(&basic_components("resistor-0603").unwrap(), &calculate(&chip_0603()).unwrap()).unwrap();
    assert_eq!(report.lands, vec![expected("1", 3_997, 0, -171_135, 70_871), expected("2", -3_997, 0, -171_135, 70_871)]);
}

/// Pads present on only one side are listed in input order, even if they could not be compared.
#[test]
fn unmatched_pad_numbers_are_listed() {
    let pattern = calculate(&chip_0603()).unwrap();
    let left = &pattern.lands[0];
    let mut footprint =
        (*fixture(vec![pad("1", left.center.x_nm, 0, left.width_nm, left.height_nm, 180), pad("4", 0, 1_000_000, 500_000, 500_000, 45)])).clone();
    let mut through_hole = basic_components("header-1x02-254").unwrap().pads[0].clone();
    through_hole.number = "3".into();
    footprint.pads.push(through_hole);
    let report = deviation(&footprint, &pattern).unwrap();
    assert_eq!(report.lands, vec![expected("1", 0, 0, 0, 0)]);
    assert!(!report.within(i64::MAX));
    assert_eq!((report.missing, report.extra), (vec!["2".to_string()], vec!["4".to_string(), "3".to_string()]));
}

/// Pads that cannot be compared on the local axes, or that are not surface lands, are refused.
#[test]
fn uncomparable_pads_are_refused() {
    let pattern = calculate(&chip_0603()).unwrap();
    let left = &pattern.lands[0];
    let angled = fixture(vec![pad("1", left.center.x_nm, 0, left.width_nm, left.height_nm, 45)]);
    assert_eq!(deviation(&angled, &pattern).unwrap_err().to_string(), "pad 1 is rotated 45°; only multiples of 90° can be compared");
    let mut through_hole = (*basic_components("header-1x02-254").unwrap()).clone();
    through_hole.pads.truncate(1);
    assert_eq!(deviation(&through_hole, &pattern).unwrap_err().to_string(), "pad 1 is a through-hole land; computed lands are surface-mount");
    for number in ["1", "3"] {
        let mut doubled = (*fixture(vec![pad(number, 0, 0, 100_000, 100_000, 0)])).clone();
        doubled.pads.push(doubled.pads[0].clone());
        assert_eq!(deviation(&doubled, &pattern).unwrap_err().to_string(), format!("pad {number} appears more than once in the footprint"));
    }
}

/// A validated footprint whose pads initially match the computed lands exactly.
fn matching_footprint(pattern: &LandPattern) -> FootprintDefinition {
    (*fixture(pattern.lands.iter().map(|land| pad(&land.number, land.center.x_nm, land.center.y_nm, land.width_nm, land.height_nm, 0)).collect()))
        .clone()
}

/// Typed footprints can bypass the saved-format geometry checks. Refuse out-of-range
/// differences in either direction, including positive sizes projected after rotation.
#[test]
fn typed_extreme_geometry_refuses_unrepresentable_deltas() -> Result<(), Box<dyn std::error::Error>> {
    let pattern = calculate(&chip_0603())?;
    let [left, right] = pattern.lands.as_slice() else { return Err("expected a two-land chip".into()) };
    let mut footprint = matching_footprint(&pattern);
    assert!(deviation(&footprint, &pattern)?.within(0));
    let overflow = |number: &str, dimension| Err(DeviationError::DeltaOutOfRange { number: number.into(), dimension });
    footprint.pads[1].center.x_nm = i64::MIN;
    assert_eq!(deviation(&footprint, &pattern), overflow("2", "centre X"));
    footprint.pads[1].center.x_nm = right.center.x_nm;
    footprint.pads[0].center.x_nm = i64::MAX;
    assert_eq!(deviation(&footprint, &pattern), overflow("1", "centre X"));
    footprint.pads[0].center.x_nm = left.center.x_nm;
    let mut wide_pattern = pattern.clone();
    footprint.pads[0].rotation = 90;
    footprint.pads[0].height_nm = i64::MAX;
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, 0, i64::MAX - left.width_nm, left.width_nm - left.height_nm));
    wide_pattern.lands[0].width_nm = -1;
    assert_eq!(deviation(&footprint, &wide_pattern), overflow("1", "extent X"));
    wide_pattern.lands[0].width_nm = left.width_nm;
    wide_pattern.lands[0].height_nm = -1;
    footprint.pads[0].height_nm = left.width_nm;
    footprint.pads[0].width_nm = i64::MAX;
    assert_eq!(deviation(&footprint, &wide_pattern), overflow("1", "extent Y"));
    Ok(())
}

/// Typed footprints carrying invalid simple mounting copper (non-positive dimensions,
/// non-circular circle axes, or out-of-range corner radii) are refused instead of
/// returning deviations or false zero-deviation matches.
#[test]
fn invalid_simple_mounting_copper_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack};

    let pattern = calculate(&chip_0603())?;
    let left = &pattern.lands[0];
    let invalid = |fp: &FootprintDefinition| {
        assert!(matches!(deviation(fp, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    };

    // Rectangle: zero/negative dimensions or non-zero corner radius.
    for (width_nm, height_nm, corner_radius_nm) in [
        (0, left.height_nm, 0),
        (left.width_nm, 0, 0),
        (-1, left.height_nm, 0),
        (left.width_nm, -1, 0),
        (i64::MIN, left.height_nm, 0),
        (left.width_nm, i64::MIN, 0),
        (left.width_nm, left.height_nm, 1),
        (left.width_nm, left.height_nm, -1),
    ] {
        let mut fp = matching_footprint(&pattern);
        fp.pads[0].width_nm = width_nm;
        fp.pads[0].height_nm = height_nm;
        fp.pads[0].corner_radius_nm = corner_radius_nm;
        invalid(&fp);
    }

    // Circle: unequal axes matching 0603 land, zero dimensions, or non-zero corner radius.
    let mut fp = matching_footprint(&pattern);
    fp.pads[0].shape = PadShape::Circle;
    assert_ne!(fp.pads[0].width_nm, fp.pads[0].height_nm);
    invalid(&fp);
    fp.pads[0].width_nm = 0;
    fp.pads[0].height_nm = 0;
    invalid(&fp);
    fp.pads[0].width_nm = left.width_nm;
    fp.pads[0].height_nm = left.width_nm;
    fp.pads[0].corner_radius_nm = 1;
    invalid(&fp);
    fp.pads[0].corner_radius_nm = 0;
    assert_eq!(deviation(&fp, &pattern)?.lands[0], expected("1", 0, 0, 0, left.width_nm - left.height_nm));

    // Rounded rectangle: corner radius must lie in 1..=min(width, height) / 2.
    let max_radius = left.width_nm.min(left.height_nm) / 2;
    for (width_nm, height_nm, corner_radius_nm) in
        [(left.width_nm, left.height_nm, 0), (left.width_nm, left.height_nm, -1), (left.width_nm, left.height_nm, max_radius + 1), (1, 1, 1)]
    {
        let mut fp = matching_footprint(&pattern);
        fp.pads[0].shape = PadShape::RoundedRectangle;
        fp.pads[0].width_nm = width_nm;
        fp.pads[0].height_nm = height_nm;
        fp.pads[0].corner_radius_nm = corner_radius_nm;
        invalid(&fp);
    }
    for radius in [1, max_radius] {
        let mut fp = matching_footprint(&pattern);
        fp.pads[0].shape = PadShape::RoundedRectangle;
        fp.pads[0].corner_radius_nm = radius;
        assert!(deviation(&fp, &pattern)?.within(0));
    }

    // Oval: positive dimensions and zero corner radius; unequal axes are valid.
    let mut fp = matching_footprint(&pattern);
    fp.pads[0].shape = PadShape::Oval;
    assert!(deviation(&fp, &pattern)?.within(0));
    fp.pads[0].corner_radius_nm = 1;
    invalid(&fp);
    fp.pads[0].corner_radius_nm = 0;
    fp.pads[0].width_nm = 0;
    invalid(&fp);

    // Padstack mounting override with invalid simple geometry is also refused.
    for bad_geometry in [
        LandGeometry { width_nm: 0, ..matching_footprint(&pattern).pads[0].land() },
        LandGeometry { shape: PadShape::Circle, ..matching_footprint(&pattern).pads[0].land() },
    ] {
        let mut fp = matching_footprint(&pattern);
        fp.pads[0].pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Mounting,
                feature: LayerFeature::Shape { land: OffsetLand { geometry: bad_geometry, offset: Point { x_nm: 0, y_nm: 0 } } },
            }],
            ..PadStack::default()
        }));
        invalid(&fp);
    }

    // Non-rounded-rectangle analytic and polygon lands also refuse a non-zero corner radius.
    let mut fp = matching_footprint(&pattern);
    fp.pads[0].shape = PadShape::Trapezoid { delta_nm: [0, 0], offset_nm: 0 };
    fp.pads[0].corner_radius_nm = 10_000;
    invalid(&fp);
    fp.pads[0].shape = PadShape::Polygon {
        points: [Point { x_nm: -100_000, y_nm: -100_000 }, Point { x_nm: 100_000, y_nm: -100_000 }, Point { x_nm: 0, y_nm: 100_000 }].into(),
        stroke_nm: 0,
    };
    invalid(&fp);
    Ok(())
}

/// A representable signed minimum still has a magnitude greater than any signed tolerance.
#[test]
fn minimum_signed_delta_has_a_total_magnitude() -> Result<(), Box<dyn std::error::Error>> {
    let pattern = calculate(&chip_0603())?;
    let mut footprint = matching_footprint(&pattern);
    footprint.pads[0].center.y_nm = i64::MAX;
    let at_max = deviation(&footprint, &pattern)?;
    assert_eq!(at_max.lands[0].largest_nm(), i64::MAX as u64);
    assert!(at_max.within(i64::MAX));
    footprint.pads[0].center.y_nm = i64::MIN;
    let at_min = deviation(&footprint, &pattern)?;
    assert_eq!(at_min.lands[0].center_y_nm, i64::MIN);
    assert_eq!(at_min.lands[0].largest_nm(), 1u64 << 63);
    assert!(!at_min.within(i64::MAX));
    assert!(!DeviationReport::default().within(-1));
    Ok(())
}

/// Shared command checks both an authoring footprint item and a loaded library footprint,
/// without requiring an open project or mutating session state.
#[test]
fn shared_command_checks_authoring_item_and_loaded_footprint_read_only() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    assert!(session.available(sources::CHECK_LAND_PATTERN_DEVIATION));

    let chip_input = serde_json::to_value(chip_0603())?;
    let from_library = session.execute(
        sources::CHECK_LAND_PATTERN_DEVIATION,
        &json!({
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "input": chip_input,
            "tolerance_nm": 171_135
        }),
    )?;
    assert_eq!(from_library["standard_edition"], GOALS_EDITION);
    assert_eq!(from_library["footprint"]["library"], "basic-components");
    assert_eq!(from_library["footprint"]["id"], "resistor-0603");
    assert_eq!(from_library["footprint"]["revision"], 4);
    assert_eq!(from_library["largest_deviation_nm"], 171_135);
    assert_eq!(from_library["tolerance_nm"], 171_135);
    assert_eq!(from_library["within_tolerance"], true);
    assert_eq!(from_library["saved"], false);
    assert_eq!(from_library["report"]["lands"].as_array().map(Vec::len), Some(2));

    let tighter = session.execute(
        sources::CHECK_LAND_PATTERN_DEVIATION,
        &json!({
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "input": chip_input,
            "tolerance_nm": 171_134
        }),
    )?;
    assert_eq!(tighter["within_tolerance"], false);

    // Authoring item path produces identical deviation metrics to the published footprint.
    let item = Item::from_footprint(&basic_components("soic8").unwrap())?;
    let item_value: Value = serde_json::from_slice(&item.encode()?)?;
    let soic_input = serde_json::to_value(soic8())?;
    let from_item = session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": item_value, "input": soic_input }))?;
    let from_soic_lib = session.execute(
        sources::CHECK_LAND_PATTERN_DEVIATION,
        &json!({
            "library": "basic-components",
            "definition": "soic8",
            "definition_revision": 1,
            "input": soic_input
        }),
    )?;
    assert_eq!(from_item["report"], from_soic_lib["report"]);
    assert_eq!(from_item["pattern"], from_soic_lib["pattern"]);
    assert_eq!(from_item["standard_edition"], "IPC-7351B");
    assert_eq!(from_item["pattern"]["goals"]["edition"], GOALS_EDITION);
    assert_eq!(from_item["largest_deviation_nm"], 418_515);
    assert!(from_item.get("tolerance_nm").is_none());
    assert!(from_item.get("within_tolerance").is_none());
    assert_eq!(from_item["saved"], false);
    Ok(())
}

/// Shared command refuses ambiguous, missing, wrong-kind, null-field, and out-of-range parameters.
#[test]
fn shared_command_refuses_invalid_sources_and_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::default();
    let chip_input = serde_json::to_value(chip_0603())?;
    let symbol_item: Value = serde_json::from_slice(&Item::new(Kind::Symbol)?.encode()?)?;
    let fp_item: Value = serde_json::from_slice(&Item::from_footprint(&basic_components("resistor-0603").unwrap())?.encode()?)?;

    let before = (session.inspect(), session.revision());
    let mut decimal_input = chip_input.clone();
    decimal_input["lead_span"]["min_nm"] = json!(1500000.0);
    let params =
        json!({"input":decimal_input,"library":"basic-components","definition":"resistor-0603","definition_revision":4.0,"tolerance_nm":1.0});
    assert_eq!(session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &params)?["tolerance_nm"], 1);
    let mut fractional = params.clone();
    fractional["tolerance_nm"] = json!(1.5);
    assert!(session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &fractional).is_err());
    let mut chip_with_pitch = params;
    chip_with_pitch["input"]["pitch_nm"] = json!(123);
    assert!(session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &chip_with_pitch).is_err());

    // Missing footprint source
    assert!(matches!(session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "input": chip_input })), Err(CommandError::InvalidParams(_))));
    // Partial library reference
    assert!(matches!(
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "library": "basic-components", "input": chip_input })),
        Err(CommandError::InvalidParams(_))
    ));
    // Both item and library reference
    assert!(matches!(
        session.execute(
            sources::CHECK_LAND_PATTERN_DEVIATION,
            &json!({
                "item": fp_item,
                "library": "basic-components",
                "definition": "resistor-0603",
                "definition_revision": 4,
                "input": chip_input
            })
        ),
        Err(CommandError::InvalidParams(_))
    ));
    // Symbol item instead of footprint
    assert!(matches!(
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": symbol_item, "input": chip_input })),
        Err(CommandError::InvalidParams(message)) if message.contains("footprint")
    ));
    // Unknown library footprint
    assert!(matches!(
        session.execute(
            sources::CHECK_LAND_PATTERN_DEVIATION,
            &json!({ "library": "basic-components", "definition": "missing-fp", "definition_revision": 1, "input": chip_input })
        ),
        Err(CommandError::InvalidParams(message)) if message.contains("Unavailable Footprint")
    ));
    // Negative tolerance_nm
    assert!(matches!(
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": fp_item, "input": chip_input, "tolerance_nm": -1 })),
        Err(CommandError::InvalidParams(_))
    ));
    // Null optional field inside `input` must be rejected to match JSON Schema
    let mut null_pitch = chip_input.clone();
    null_pitch["pitch_nm"] = Value::Null;
    assert!(matches!(
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": fp_item, "input": null_pitch })),
        Err(CommandError::InvalidParams(message)) if message.contains("null")
    ));
    // Unknown field inside `input`
    let mut extra_field = chip_input.clone();
    extra_field["unexpected"] = json!(1);
    assert!(matches!(
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": fp_item, "input": extra_field })),
        Err(CommandError::InvalidParams(_))
    ));
    // Reversed limits report the domain error
    let mut reversed = chip_input.clone();
    reversed["lead_span"] = json!({ "min_nm": 2_000_000, "max_nm": 1_000_000 });
    assert!(matches!(
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": fp_item, "input": reversed })),
        Err(CommandError::InvalidParams(message)) if message.contains("exceeds its maximum")
    ));
    assert_eq!((session.inspect(), session.revision()), before);
    Ok(())
}

/// Serde's positional structs and externally tagged unit variants aren't command wire formats.
#[test]
fn command_requires_named_limits_and_string_choices() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({}))?;
    let snapshot = session.snapshot().unwrap();
    let before = (session.inspect(), session.revision());
    for (input, name, revision) in [(chip_0603(), "resistor-0603", 4), (soic8(), "soic8", 1)] {
        let params = json!({ "library": "basic-components", "definition": name, "definition_revision": revision, "input": input });
        session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &params)?;
        for key in ["family", "density", "lead_span", "terminal_length", "terminal_width", "body_width"] {
            let Some(value) = params["input"].get(key) else { continue };
            let mut alternate = params.clone();
            alternate["input"][key] =
                if let Some(choice) = value.as_str() { json!({ (choice): null }) } else { json!([value["min_nm"], value["max_nm"]]) };
            let result = session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &alternate);
            assert!(matches!(result, Err(CommandError::InvalidParams(message)) if message.contains(key)), "{alternate}");
            assert!(std::sync::Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
            assert_eq!((session.inspect(), session.revision()), before);
        }
    }
    Ok(())
}

/// Only mounting copper counts: a matching pin anchor, mask, or default land is not enough.
#[test]
fn command_compares_effective_mounting_copper_without_editing() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack};
    let input = chip_0603();
    let pattern = calculate(&input)?;
    let mut definition = matching_footprint(&pattern);
    let geometry = definition.pads[0].land();
    let exact = OffsetLand { geometry: geometry.clone(), offset: Point { x_nm: 0, y_nm: 0 } };
    let shifted = OffsetLand { offset: Point { x_nm: 100_000, y_nm: -50_000 }, ..exact.clone() };
    let turned = OffsetLand {
        geometry: crate::board::padstack::LandGeometry {
            rotation: 90,
            width_nm: geometry.height_nm + 123,
            height_nm: geometry.width_nm - 456,
            ..geometry
        },
        ..exact.clone()
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({}))?;
    let snapshot = session.snapshot().unwrap();
    let before = (session.inspect(), session.revision());
    for (feature, deltas) in [
        (LayerFeature::Shape { land: shifted }, Some([100_000, -50_000, 0, 0])),
        (LayerFeature::Shape { land: turned }, Some([0, 0, -456, 123])),
        (LayerFeature::Omitted, None),
    ] {
        definition.pads[0].pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature }],
            mounting_mask: Some(LayerFeature::Shape { land: exact.clone() }),
            ..PadStack::default()
        }));
        let item = Item::from_footprint(&definition)?;
        let result = session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": item, "input": input, "tolerance_nm": 0 }));
        if let Some([x, y, w, h]) = deltas {
            let reply = result?;
            assert_eq!(reply["report"]["lands"][0], json!(expected("1", x, y, w, h)));
            assert_eq!(reply["largest_deviation_nm"], json!(expected("1", x, y, w, h).largest_nm()));
            assert_eq!(reply["within_tolerance"], false);
            assert_eq!(reply["saved"], false);
        } else {
            assert!(matches!(result, Err(CommandError::InvalidParams(message)) if message.contains("pad 1 has no mounting copper")));
        }
        assert!(std::sync::Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
        assert_eq!((session.inspect(), session.revision()), before);
    }
    Ok(())
}

/// Running the command with an open project never mutates revision, inspection or undo history.
#[test]
fn shared_command_preserves_open_project_and_history() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before_inspect = session.inspect();
    let before_rev = session.revision();
    let reply = session.execute(
        sources::CHECK_LAND_PATTERN_DEVIATION,
        &json!({
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "input": serde_json::to_value(chip_0603())?
        }),
    )?;
    assert_eq!(reply["saved"], false);
    assert_eq!(session.inspect(), before_inspect);
    assert_eq!(session.revision(), before_rev);
    Ok(())
}

/// Polygon mounting copper is measured from its rotated vertices expanded by `stroke_nm / 2`,
/// never from the cached `width_nm`/`height_nm` envelope.
#[test]
fn polygon_pad_measures_actual_rotated_copper_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let input = chip_0603();
    let pattern = calculate(&input)?;
    let left = &pattern.lands[0];
    let mut footprint = matching_footprint(&pattern);
    // Asymmetric convex quadrilateral enclosing (0, 0) while width_nm/height_nm still match `left`.
    // Local X in [-200_000, +500_001] (span 700_001, midpoint +150_000.5), Y in [-300_000, +400_000] (span 700_000, midpoint +50_000).
    let points: std::sync::Arc<[Point]> = [
        Point { x_nm: -200_000, y_nm: -300_000 },
        Point { x_nm: 500_001, y_nm: -300_000 },
        Point { x_nm: 500_001, y_nm: 400_000 },
        Point { x_nm: -200_000, y_nm: 400_000 },
    ]
    .into();
    let stroke_nm = 100_001;
    let w0 = 700_001 + stroke_nm;
    let h0 = 700_000 + stroke_nm;
    footprint.pads[0].shape = PadShape::Polygon { points, stroke_nm };

    for (rotation, cx, cy, w, h) in
        [(0, 150_001, 50_000, w0, h0), (90, 50_000, -150_001, h0, w0), (180, -150_001, -50_000, w0, h0), (270, -50_000, 150_001, h0, w0)]
    {
        footprint.pads[0].rotation = rotation;
        let report = deviation(&footprint, &pattern)?;
        assert_eq!(report.lands[0], expected("1", cx, cy, w - left.width_nm, h - left.height_nm), "rotation {rotation}");
        assert!(!report.within(0));
    }

    // Verify the shared command accepts a validated polygon authoring item and does not report 0 nm.
    footprint.pads[0].rotation = 0;
    footprint.pads[0].update_polygon_envelope();
    let item = Item::from_footprint(&footprint)?;
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    let reply = session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": item, "input": input, "tolerance_nm": 0 }))?;
    assert_eq!(reply["within_tolerance"], false);
    assert_eq!(reply["report"]["lands"][0], json!(expected("1", 150_001, 50_000, w0 - left.width_nm, h0 - left.height_nm)));

    // Invalid typed polygons are refused rather than returning bogus bounds.
    footprint.pads[0].shape = PadShape::Polygon { points: [Point { x_nm: 0, y_nm: 0 }].into(), stroke_nm: 0 };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    footprint.pads[0].shape = PadShape::Polygon {
        points: [Point { x_nm: -10, y_nm: -10 }, Point { x_nm: 10, y_nm: -10 }, Point { x_nm: 0, y_nm: 10 }].into(),
        stroke_nm: -1,
    };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    footprint.pads[0].shape =
        PadShape::Polygon { points: [Point { x_nm: -10, y_nm: 0 }, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10, y_nm: 0 }].into(), stroke_nm: 0 };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    Ok(())
}

/// Compound pads include all primitives and `offset_nm` in their bounding box, not just anchor size.
#[test]
fn compound_pad_measures_primitives_offset_and_rotation() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive as CompoundPrimitive};

    let input = chip_0603();
    let pattern = calculate(&input)?;
    let left = &pattern.lands[0];
    let mut footprint = matching_footprint(&pattern);
    let compound = std::sync::Arc::new(CompoundPad {
        anchor: Anchor::Rectangle,
        primitives: vec![CompoundPrimitive::Line { start: Point { x_nm: 0, y_nm: 0 }, end: Point { x_nm: 600_000, y_nm: 0 }, stroke_nm: 200_000 }],
    });
    footprint.pads[0].shape = PadShape::Compound { geometry: compound.clone(), offset_nm: 0, paste_anchor_height_nm: None };

    // Anchor matches `left` exactly, but the +X lobe pushes max X to +700_000 (from +460_567.5).
    let unoffset = deviation(&footprint, &pattern)?;
    assert_eq!(unoffset.lands[0], expected("1", 119_716, 0, 239_433, 0));
    assert!(!unoffset.within(0));

    // Positive offset expands all four sides by +50_000 nm; 90° CCW turns local (x, y) to (y, -x).
    footprint.pads[0].shape = PadShape::Compound { geometry: compound.clone(), offset_nm: 50_000, paste_anchor_height_nm: None };
    let dilated = deviation(&footprint, &pattern)?;
    assert_eq!(dilated.lands[0], expected("1", 119_716, 0, 339_433, 100_000));

    footprint.pads[0].rotation = 90;
    let rotated = deviation(&footprint, &pattern)?;
    assert_eq!(rotated.lands[0], expected("1", 0, -119_716, 1_029_129 - left.width_nm, 1_260_568 - left.height_nm));

    // Shared command check on a valid compound footprint item reports the same non-zero deviation.
    footprint.pads[0].rotation = 0;
    let item = Item::from_footprint(&footprint)?;
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    let reply = session.execute(sources::CHECK_LAND_PATTERN_DEVIATION, &json!({ "item": item, "input": input, "tolerance_nm": 0 }))?;
    assert_eq!(reply["within_tolerance"], false);
    assert_eq!(reply["report"]["lands"][0], json!(expected("1", 119_716, 0, 339_433, 100_000)));

    // Paste anchor add-back is not valid on mounting copper.
    footprint.pads[0].shape =
        PadShape::Compound { geometry: compound.clone(), offset_nm: -50_000, paste_anchor_height_nm: Some(left.height_nm - 50_000) };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));

    // Disconnected primitives or over-erosion to empty copper are refused.
    let detached = std::sync::Arc::new(CompoundPad {
        anchor: Anchor::Rectangle,
        primitives: vec![CompoundPrimitive::Circle {
            center: Point { x_nm: 5_000_000, y_nm: 0 },
            end: Point { x_nm: 5_100_000, y_nm: 0 },
            stroke_nm: 0,
            filled: true,
        }],
    });
    footprint.pads[0].shape = PadShape::Compound { geometry: detached, offset_nm: 0, paste_anchor_height_nm: None };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    footprint.pads[0].shape = PadShape::Compound { geometry: compound, offset_nm: -1_000_000, paste_anchor_height_nm: None };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    Ok(())
}

/// Chamfered rectangles include `offset_nm` (including erosion of chamfered corners) in their bounds.
#[test]
fn chamfered_rectangle_pad_measures_offset_and_erosion() -> Result<(), Box<dyn std::error::Error>> {
    let pattern = calculate(&chip_0603())?;
    let left = &pattern.lands[0];
    let mut footprint = matching_footprint(&pattern);

    footprint.pads[0].shape =
        PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 200_000, chamfered: [true, false, true, false], offset_nm: 0 };
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, 0, 0, 0));

    footprint.pads[0].shape =
        PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 200_000, chamfered: [true, false, true, false], offset_nm: 30_000 };
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, 0, 60_000, 60_000));

    footprint.pads[0].shape =
        PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 200_000, chamfered: [true, false, true, false], offset_nm: -30_000 };
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, 0, -60_000, -60_000));

    // On a square whose top two 45° chamfers meet at (0, -400_000), eroding by 50_000 nm
    // retreats the top vertex by 50_000 * sqrt(2) (~70_711 nm) instead of 50_000 nm, shifting Y center too.
    footprint.pads[0].width_nm = 800_000;
    footprint.pads[0].height_nm = 800_000;
    footprint.pads[0].shape =
        PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 500_000, chamfered: [true, true, false, false], offset_nm: -50_000 };
    let y0 = -400_000.0 + 50_000.0 * std::f64::consts::SQRT_2;
    let y1 = 350_000.0;
    let expected_cy = ((y0 + y1) * 0.5).round() as i64;
    let expected_h = (y1 - y0).round() as i64;
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, expected_cy, 700_000 - left.width_nm, expected_h - left.height_nm));

    // Crossed chamfers are refused.
    footprint.pads[0].shape =
        PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 600_000, chamfered: [true, true, false, false], offset_nm: 0 };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    Ok(())
}

/// Trapezoid pads include `delta_nm`, `offset_nm` (including asymmetric erosion), and rotation.
#[test]
fn trapezoid_pad_measures_taper_offset_and_rotation() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack};

    let pattern = calculate(&chip_0603())?;
    let left = &pattern.lands[0];
    let mut footprint = matching_footprint(&pattern);

    // Taper widens X by |dy| = 120_000 and Y by |dx| = 200_000.
    footprint.pads[0].shape = PadShape::Trapezoid { delta_nm: [200_000, -120_000], offset_nm: 0 };
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, 0, 120_000, 200_000));

    // Positive offset expands all four sides by +40_000 nm; 90° rotation swaps X and Y extents.
    footprint.pads[0].shape = PadShape::Trapezoid { delta_nm: [200_000, -120_000], offset_nm: 40_000 };
    assert_eq!(deviation(&footprint, &pattern)?.lands[0], expected("1", 0, 0, 200_000, 280_000));
    footprint.pads[0].rotation = 90;
    assert_eq!(
        deviation(&footprint, &pattern)?.lands[0],
        expected("1", 0, 0, (left.height_nm + 280_000) - left.width_nm, (left.width_nm + 200_000) - left.height_nm)
    );

    // Triangular limit (800_000 x 800_000, delta [800_000, 0]) eroded by 50_000 nm:
    // left edge moves to -350_000, right 90° tip moves to 400_000 - 50_000 * sqrt(2),
    // shifting the X centre leftward by ~10_355 nm.
    footprint.pads[0].rotation = 0;
    footprint.pads[0].width_nm = 800_000;
    footprint.pads[0].height_nm = 800_000;
    footprint.pads[0].shape = PadShape::Trapezoid { delta_nm: [800_000, 0], offset_nm: -50_000 };
    let x0 = -350_000.0;
    let x1 = 400_000.0 - 50_000.0 * std::f64::consts::SQRT_2;
    let y_half = 750_000.0 - 50_000.0 * std::f64::consts::SQRT_2;
    assert_eq!(
        deviation(&footprint, &pattern)?.lands[0],
        expected("1", ((x0 + x1) * 0.5).round() as i64, 0, (x1 - x0).round() as i64 - left.width_nm, (2.0 * y_half).round() as i64 - left.height_nm)
    );

    // A padstack mounting override carrying a trapezoid takes precedence over a matching default rectangle.
    let mut overridden = matching_footprint(&pattern);
    let mut mounting_geometry = overridden.pads[0].land();
    mounting_geometry.shape = PadShape::Trapezoid { delta_nm: [100_000, 60_000], offset_nm: 25_000 };
    overridden.pads[0].pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape { land: OffsetLand { geometry: mounting_geometry, offset: Point { x_nm: 10_000, y_nm: -20_000 } } },
        }],
        ..PadStack::default()
    }));
    assert_eq!(deviation(&overridden, &pattern)?.lands[0], expected("1", 10_000, -20_000, 110_000, 150_000));

    // Folded trapezoid is refused.
    footprint.pads[0].shape = PadShape::Trapezoid { delta_nm: [900_000, 0], offset_nm: 0 };
    assert!(matches!(deviation(&footprint, &pattern), Err(DeviationError::InvalidMountingCopper { ref number, .. }) if number == "1"));
    Ok(())
}
