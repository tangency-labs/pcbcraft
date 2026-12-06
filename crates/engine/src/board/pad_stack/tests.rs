use super::*;
use crate::board::definition::{CURRENT_FORMAT, CircularNpth, FootprintDefinition, read_saved, write_saved};
use crate::board::slot::PlatedSlot;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// An edit a test applies to a saved record before reading it back.
type Edit<'a> = &'a dyn Fn(&mut Value);

const RESISTOR: &str = include_str!("../../../../../libraries/basic-components/footprints/resistor-0402.json");
const HEADER: &str = include_str!("../../../../../libraries/basic-components/footprints/header-1x02-254.json");
const MAX: i64 = MAX_OFFSET_NM;

/// A through-hole pad, a surface pad, a slotted pad and a mechanical hole that together use
/// every field of the record.
fn full_stacks() -> Value {
    json!([
        {"number":"2","center":{"x_nm":1_270_000,"y_nm":0},"stack":{
            "hole":{"shape":"circle","width_nm":1_000_000,"method":"laser","plating":"plated","span":"through",
                "tolerance":{"plus_nm":50_000,"minus_nm":50_000},"press_fit":true,"keep_open":true,
                "counterbore":[{"side":"opposite_side","diameter_nm":1_400_000,"depth_nm":300_000}],
                "countersink":[{"side":"component_side","diameter_nm":1_500_000,"angle_mdeg":90_000}],
                "drilled":{"width_nm":1_100_000,"tolerance":{"plus_nm":10_000,"minus_nm":10_000}},
                "tool":{"size_nm":1_100_000}},
            "lands":{"component_side":{"shape":"roundrect","size_x_nm":1_700_000,"size_y_nm":1_700_000,"radius_ratio_ppm":250_000},
                "inner":"same",
                "opposite_side":{"shape":"chamfered_rect","size_x_nm":1_700_000,"size_y_nm":1_700_000,"chamfer_ratio_ppm":100_000,
                    "chamfered_corners":["top_left","bottom_right"]},
                "inner_by_index":[{"index":1,"land":{"shape":"roundrect","size_x_nm":1_600_000,"size_y_nm":1_600_000,"radius_nm":200_000}}]},
            "unconnected_inner":"none",
            "thermal":[{"purpose":"inner","connect":"relief","spokes":4,"spoke_width_nm":250_000,"gap_nm":250_000,"angle_mdeg":45_000,
                "antipad_clearance_nm":300_000}],
            "mask":{"component_side":{"mode":"expansion","expansion_nm":50_000,"from":"pad"},"opposite_side":{"mode":"none"}},
            "paste":{"component_side":{"mode":"shapes","shapes":[{"shape":"circle","size_x_nm":800_000,"size_y_nm":800_000}]}},
            "template":{"library":"stack-templates","id":"th-1000","revision":2}}},
        {"number":"3","center":{"x_nm":0,"y_nm":2_540_000},"stack":{
            "lands":{"component_side":{"shape":"polygon","rotation_mdeg":15_000,"offset_x_nm":100_000,"offset_y_nm":-100_000,
                "vertices":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0,"arc_mdeg":90_000},{"x_nm":0,"y_nm":1_000_000}]},
                "inner":"none","opposite_side":"none"}}},
        {"number":"4","center":{"x_nm":0,"y_nm":-2_540_000},"stack":{
            "hole":{"shape":"rect","width_nm":800_000,"length_nm":2_000_000,"corner_radius_nm":100_000,"rotation_mdeg":90_000,
                "plating":"plated","length_tolerance":{"plus_nm":20_000,"minus_nm":20_000},"castellated":true,
                "drilled":{"width_nm":900_000,"length_nm":2_100_000},"tool":{"size_nm":900_000}},
            "lands":{"component_side":{"shape":"chamfered_rect","size_x_nm":1_400_000,"size_y_nm":2_600_000,"chamfer_nm":200_000,
                "chamfered_corners":["top_right"]},"inner":"same","opposite_side":{"shape":"oval","size_x_nm":1_400_000,"size_y_nm":2_600_000}}}},
        {"center":{"x_nm":5_000_000,"y_nm":0},"stack":{
            "hole":{"shape":"circle","width_nm":3_200_000,"method":"punched","plating":"non_plated"},
            "lands":{"component_side":"none","inner":"none","opposite_side":"none"},
            "mask":{"opposite_side":{"mode":"expansion","expansion_nm":-20_000,"from":"hole"}}}}
    ])
}

/// The bundled header with its second pad and every new field moved into pad stacks.
fn full_definition() -> Value {
    let mut value: Value = serde_json::from_str(HEADER).unwrap();
    value["format"] = json!(CURRENT_FORMAT);
    value["library"] = json!("stack-fixture");
    value["pads"].as_array_mut().unwrap().truncate(1);
    value["pad_stacks"] = full_stacks();
    value
}

/// Read a definition from JSON through the saved-file codec.
fn read(value: &Value) -> Result<FootprintDefinition, String> {
    read_saved(&serde_json::to_vec(value).unwrap()).map(|definition| (*definition).clone())
}

/// Read and check one stack, returning decoding and validation errors alike.
fn check(stack: &Value, numbered: bool) -> Result<(), String> {
    serde_json::from_value::<PadStack>(stack.clone()).map_err(|error| error.to_string())?.validate(numbered)
}

/// Every object key anywhere in the value.
fn keys(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => map.iter().for_each(|(key, child)| {
            found.insert(key.clone());
            keys(child, found);
        }),
        Value::Array(items) => items.iter().for_each(|child| keys(child, found)),
        _ => {}
    }
}

/// Bundled legacy footprints keep their exact bytes and read as stacks with the old meaning.
#[test]
fn legacy_footprints_keep_bytes_and_read_as_stacks() {
    for text in [RESISTOR, HEADER] {
        let definition = read_saved(text.as_bytes()).unwrap();
        let saved = write_saved(&definition).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap(), serde_json::from_str::<Value>(text).unwrap());
        assert_eq!(write_saved(&read_saved(&saved).unwrap()).unwrap(), saved);
        assert!(definition.pad_stacks.is_empty());
        assert!(definition.hole_findings().is_empty());
        definition.check_project_use().unwrap();
        let stacks = definition.pad_stacks();
        assert_eq!(stacks.len(), definition.pads.len());
        for (stacked, pad) in stacks.iter().zip(&definition.pads) {
            assert_eq!(stacked.number.as_deref(), Some(pad.number.as_str()));
            assert_eq!(stacked.center, pad.center);
            stacked.stack.validate(true).unwrap();
        }
    }
    let resistor = read_saved(RESISTOR.as_bytes()).unwrap().pad_stacks();
    assert!(resistor.iter().all(|s| s.stack.hole.is_none() && s.stack.lands.inner == Land::Rule(LandRule::None)));
    let header = read_saved(HEADER.as_bytes()).unwrap().pad_stacks();
    assert_eq!(header[0].stack.hole, Some(Hole::circle(1_000_000, Plating::Plated)));
    assert_eq!(header[0].stack.lands.component_side, Land::Shape(Box::new(LandShape::rect(1_700_000, 1_700_000))));
    assert_eq!(header[1].stack.lands.inner, Land::Rule(LandRule::Same));
    let Land::Shape(round) = &header[1].stack.lands.component_side else { panic!("a legacy pad has a land shape") };
    assert_eq!(round.shape, LandKind::Circle);
}

/// Slotted pads and circular non-plated holes keep their geometry in the stack view.
#[test]
fn slots_and_mechanical_holes_read_as_stacks() {
    let mut definition = (*read_saved(HEADER.as_bytes()).unwrap()).clone();
    definition.pads[0].drill_nm = None;
    definition.pads[0].plated_slot = Some(PlatedSlot::new(600_000, 1_200_000, 90_000).unwrap());
    definition.pads[0].rotation = 45;
    definition.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 4_000_000 }, diameter_nm: 2_000_000, machining: Vec::new() });
    let stacks = definition.pad_stacks();
    let slot = stacks[0].stack.hole.as_ref().unwrap();
    assert_eq!((slot.shape, slot.width_nm, slot.length_nm, slot.rotation_mdeg), (HoleShape::Obround, 600_000, Some(1_200_000), 90_000));
    let Land::Shape(land) = &stacks[0].stack.lands.component_side else { panic!("a legacy pad has a land shape") };
    assert_eq!(land.rotation_mdeg, 45_000);
    assert_eq!(stacks[2].number, None);
    assert_eq!(stacks[2].stack.hole, Some(Hole::circle(2_000_000, Plating::NonPlated)));
    assert_eq!(stacks[2].stack.lands, Lands::none());
    for stacked in &stacks {
        stacked.stack.validate(stacked.number.is_some()).unwrap();
    }
    assert!(definition.has_plated_slots());
}

/// A footprint using every field round-trips exactly and lists its stacks after legacy pads.
#[test]
fn full_pad_stack_definition_round_trips() {
    let value = full_definition();
    let definition = read(&value).unwrap();
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(read(&serde_json::from_slice(&bytes).unwrap()).unwrap(), definition);
    assert_eq!(write_saved(&read_saved(&bytes).unwrap()).unwrap(), bytes);
    let mut found = BTreeSet::new();
    keys(&serde_json::from_slice(&bytes).unwrap(), &mut found);
    for name in [
        "pad_stacks",
        "number",
        "center",
        "stack",
        "hole",
        "shape",
        "width_nm",
        "length_nm",
        "corner_radius_nm",
        "rotation_mdeg",
        "method",
        "plating",
        "tolerance",
        "length_tolerance",
        "plus_nm",
        "minus_nm",
        "press_fit",
        "keep_open",
        "castellated",
        "counterbore",
        "countersink",
        "side",
        "diameter_nm",
        "depth_nm",
        "angle_mdeg",
        "drilled",
        "tool",
        "size_nm",
        "lands",
        "component_side",
        "inner",
        "opposite_side",
        "inner_by_index",
        "index",
        "land",
        "size_x_nm",
        "size_y_nm",
        "offset_x_nm",
        "offset_y_nm",
        "radius_nm",
        "radius_ratio_ppm",
        "chamfer_nm",
        "chamfer_ratio_ppm",
        "chamfered_corners",
        "vertices",
        "x_nm",
        "y_nm",
        "arc_mdeg",
        "unconnected_inner",
        "thermal",
        "purpose",
        "connect",
        "spokes",
        "spoke_width_nm",
        "gap_nm",
        "antipad_clearance_nm",
        "mask",
        "paste",
        "mode",
        "expansion_nm",
        "from",
        "shapes",
        "template",
        "library",
        "id",
        "revision",
    ] {
        assert!(found.contains(name), "the saved record lacks {name}");
    }
    let numbers: Vec<_> = definition.pad_stacks().into_iter().map(|stacked| stacked.number).collect();
    assert_eq!(numbers, [Some("1".to_string()), Some("2".to_string()), Some("3".to_string()), Some("4".to_string()), None]);
    assert!(definition.hole_findings().is_empty(), "{:?}", definition.hole_findings());
    assert!(definition.check_project_use().unwrap_err().contains("cannot be used in projects or boards yet"));
}

/// Definition-level refusals: an empty list, shared numbers, unknown fields and format pairs.
#[test]
fn pad_stack_definition_refusals() {
    let value = full_definition();
    let refused = |change: &dyn Fn(&mut Value), expected: &str| {
        let mut changed = value.clone();
        change(&mut changed);
        let error = read(&changed).unwrap_err();
        assert!(error.contains(expected), "expected {expected}, got {error}");
    };
    refused(&|v| v["pad_stacks"] = json!([]), "expected 1–1024 pad stacks");
    refused(&|v| v["pad_stacks"][0]["number"] = json!("1"), "pad identities");
    refused(&|v| v["pad_stacks"][1]["number"] = json!(""), "valid pad number");
    refused(&|v| v["pad_stacks"][1]["center"]["x_nm"] = json!(MAX + 1), "bounded centre");
    refused(&|v| v["pad_stacks"][1]["stack"]["colour"] = json!("red"), "unknown field `colour`");
    refused(&|v| v["pad_stacks"][0]["stack"]["hole"]["drill_nm"] = json!(1), "unknown field `drill_nm`");
    refused(&|v| v["format"] = json!("pcbcraft-footprint/5"), "pad stacks need the pad-stack footprint format");
    refused(&|v| v["format"] = json!("pcbcraft-footprint/1"), "pad stacks need the pad-stack footprint format");
    refused(&|v| v["format"] = json!("pcbcraft-footprint/7"), "pad stacks need the pad-stack footprint format");
    let mut stacks_only = value.clone();
    stacks_only["pads"] = json!([]);
    read(&stacks_only).unwrap();
    let mut too_many = value.clone();
    let pad = too_many["pads"][0].clone();
    let numbered = |i: usize| {
        let mut p = pad.clone();
        p["number"] = json!(format!("P{i}"));
        p
    };
    too_many["pads"] = json!((0..1020).map(numbered).collect::<Vec<_>>());
    read(&too_many).unwrap();
    let mut over = too_many.clone();
    over["pads"].as_array_mut().unwrap().push(numbered(1020));
    assert_eq!(read(&over).unwrap_err(), "a footprint has at most 1024 pads, not 1025");
}

/// Format 14 allows orientation and explicit stacks together. A stack number can be pin 1.
#[test]
fn orientation_accepts_a_numbered_stack() -> Result<(), String> {
    let mut value = full_definition();
    value["orientation"] = json!({"polarized":true,"pin_1":"3","zero":"ipc-7351"});
    let definition = read(&value)?;
    let bytes = write_saved(&definition)?;
    let saved: Value = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    assert_eq!(saved["orientation"], value["orientation"]);
    assert_eq!(read(&saved)?, definition);
    assert!(!crate::board::orientation::orientation_marked(&definition, crate::board::silkscreen::Settings::default()));
    value["orientation"]["pin_1"] = json!("8");
    assert!(matches!(read(&value), Err(error) if error.contains("orientation pin_1 names no pad")));
    Ok(())
}

/// No surface or mechanical stack can add inner copper through an unconnected-layer override.
/// Only the component side of a surface pad may override the plane connection.
#[test]
fn surface_and_mechanical_stacks_refuse_stray_copper() {
    let stacks = full_stacks();
    let shape = json!({"shape":"circle","size_x_nm":2_000_000,"size_y_nm":2_000_000});
    for (index, numbered, reason) in [(1, true, "surface pad has no other copper"), (3, false, "mechanical hole without a pad number")] {
        let mut stack = stacks[index]["stack"].clone();
        assert!(check(&stack, numbered).is_ok(), "omitted override");
        for rule in ["same", "none"] {
            stack["unconnected_inner"] = json!(rule);
            assert!(check(&stack, numbered).is_ok(), "rule {rule}");
        }
        stack["unconnected_inner"] = shape.clone();
        assert!(matches!(check(&stack, numbered), Err(error) if error.contains(reason)));
    }
    let mut surface = stacks[1]["stack"].clone();
    surface["thermal"] = json!([{"purpose":"component_side","connect":"direct"}]);
    assert!(check(&surface, true).is_ok(), "component-side override");
    for purpose in ["inner", "opposite_side"] {
        surface["thermal"][0]["purpose"] = json!(purpose);
        assert!(matches!(check(&surface, true), Err(error) if error.contains("surface pad has no other copper")));
    }
}

/// A minimal plated through-hole stack for single-field boundary checks.
fn plated() -> Value {
    json!({"hole":{"shape":"circle","width_nm":1_000_000,"plating":"plated"},
        "lands":{"component_side":{"shape":"circle","size_x_nm":1_800_000,"size_y_nm":1_800_000},"inner":"same","opposite_side":"same"}})
}

/// Apply one change to the minimal stack and check it.
fn with(change: impl Fn(&mut Value), numbered: bool) -> Result<(), String> {
    let mut stack = plated();
    change(&mut stack);
    check(&stack, numbered)
}

/// Each bound is accepted at its limit and refused one step past it.
#[test]
fn pad_stack_boundaries() {
    let pairs: [(Edit<'_>, Edit<'_>); 9] = [
        (&|s| s["hole"]["width_nm"] = json!(MAX), &|s| s["hole"]["width_nm"] = json!(MAX + 1)),
        (&|s| s["hole"]["width_nm"] = json!(1), &|s| s["hole"]["width_nm"] = json!(0)),
        (&|s| s["hole"]["rotation_mdeg"] = json!(359_999), &|s| s["hole"]["rotation_mdeg"] = json!(360_000)),
        (&|s| s["lands"]["component_side"] = json!({"shape":"roundrect","size_x_nm":2,"size_y_nm":2,"radius_ratio_ppm":500_000}), &|s| {
            s["lands"]["component_side"] = json!({"shape":"roundrect","size_x_nm":2,"size_y_nm":2,"radius_ratio_ppm":500_001})
        }),
        (&|s| s["lands"]["component_side"] = json!({"shape":"roundrect","size_x_nm":2_000,"size_y_nm":1_000,"radius_nm":500}), &|s| {
            s["lands"]["component_side"] = json!({"shape":"roundrect","size_x_nm":2_000,"size_y_nm":1_000,"radius_nm":501})
        }),
        (&|s| s["lands"]["component_side"] = polygon(256), &|s| s["lands"]["component_side"] = polygon(257)),
        (&|s| s["lands"]["component_side"] = polygon(3), &|s| s["lands"]["component_side"] = polygon(2)),
        (&|s| s["lands"]["inner_by_index"] = json!([{"index":62,"land":"none"}]), &|s| {
            s["lands"]["inner_by_index"] = json!([{"index":63,"land":"none"}])
        }),
        (&|s| s["lands"]["inner_by_index"] = json!([{"index":1,"land":"none"}]), &|s| {
            s["lands"]["inner_by_index"] = json!([{"index":0,"land":"none"}])
        }),
    ];
    let hole = "a hole needs a finished width";
    let land = |kind: &str| format!("invalid {kind} land");
    let index_error = "inner layer indices are distinct";
    let expected = [
        hole.into(),
        hole.into(),
        hole.into(),
        land("Roundrect"),
        land("Roundrect"),
        land("Polygon"),
        land("Polygon"),
        index_error.into(),
        index_error.into(),
    ];
    for (index, ((accepted, refused), expected)) in pairs.iter().zip(expected).enumerate() {
        with(accepted, true).unwrap_or_else(|error| panic!("pair {index} refused its limit: {error}"));
        let error: String = with(refused, true).err().unwrap_or_default();
        assert!(error.contains(&expected), "pair {index}: expected {expected}, got {error:?}");
    }
}

/// A polygon land with `n` vertices on a circle.
fn polygon(n: usize) -> Value {
    let vertices: Vec<Value> = (0..n)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / n as f64;
            json!({"x_nm":(angle.cos() * 1_000_000.).round() as i64,"y_nm":(angle.sin() * 1_000_000.).round() as i64})
        })
        .collect();
    json!({"shape":"polygon","vertices":vertices})
}

/// Structural refusals of the hole, counterholes, plating and openings.
#[test]
fn pad_stack_structure_refusals() {
    let refused: [(Edit<'_>, bool); 14] = [
        (&|s| s["hole"]["plating"] = json!("non_plated"), true),
        (&|_| {}, false),
        (&|s| s["hole"] = json!({"shape":"obround","width_nm":1_000_000,"length_nm":999_999,"plating":"plated"}), true),
        (&|s| s["hole"] = json!({"shape":"circle","width_nm":1_000_000,"length_nm":1_000_000,"plating":"plated"}), true),
        (
            &|s| {
                s["hole"] = json!({"shape":"obround","width_nm":1_000_000,"length_nm":2_000_000,"plating":"plated",
                    "counterbore":[{"side":"component_side","diameter_nm":2_000_000,"depth_nm":100_000}]})
            },
            true,
        ),
        (
            &|s| {
                s["hole"]["counterbore"] = json!([{"side":"component_side","diameter_nm":2_000_000,"depth_nm":100_000}]);
                s["hole"]["countersink"] = json!([{"side":"component_side","diameter_nm":2_000_000,"angle_mdeg":90_000}]);
            },
            true,
        ),
        (&|s| s["hole"]["counterbore"] = json!([{"side":"component_side","diameter_nm":1_000_000,"depth_nm":100_000}]), true),
        (&|s| s["hole"]["countersink"] = json!([{"side":"component_side","diameter_nm":2_000_000,"angle_mdeg":180_000}]), true),
        (
            &|s| {
                s["hole"]["plating"] = json!("non_plated");
                s["hole"]["castellated"] = json!(true);
                s["lands"] = json!({"component_side":"none","inner":"none","opposite_side":"none"})
            },
            false,
        ),
        (&|s| s["hole"]["tolerance"] = json!({"plus_nm":0,"minus_nm":1_000_000}), true),
        (&|s| s["hole"]["protection"] = json!({"type":"i_a"}), true),
        (&|s| s["hole"]["backdrill"] = json!([{"side":"opposite_side","keep_layer":"0b9f2c55-3d4e-4f61-8a7b-9c0d1e2f3a4b"}]), true),
        (&|s| s["thermal"] = json!([{"purpose":"inner","connect":"relief","spokes":4}]), true),
        (
            &|s| {
                s.as_object_mut().unwrap().remove("hole");
                s["lands"]["inner"] = json!("none");
                s["lands"]["opposite_side"] = json!("none");
                s["mask"] = json!({"component_side":{"mode":"expansion","expansion_nm":0,"from":"hole"}})
            },
            true,
        ),
    ];
    let counterholes = "counterbores and countersinks";
    let expected = [
        "a pad's hole is plated",
        "a mechanical hole without a pad number",
        "an obround hole is at least as long",
        "a circular hole has no length",
        counterholes,
        counterholes,
        counterholes,
        counterholes,
        "must be plated",
        "a hole tolerance",
        "unknown field `protection`",
        "unknown field `backdrill`",
        "plane connection",
        "a mask or paste opening",
    ];
    for (index, ((change, numbered), expected)) in refused.iter().zip(expected).enumerate() {
        let error = with(change, *numbered).err().unwrap_or_default();
        assert!(error.contains(expected), "change {index}: expected {expected}, got {error:?}");
    }
    // A surface pad has copper on its component side only.
    assert!(
        with(
            |s| {
                s.as_object_mut().unwrap().remove("hole");
            },
            true,
        )
        .err()
        .unwrap_or_default()
        .contains("a surface pad has no other copper")
    );
    with(
        |s| {
            s.as_object_mut().unwrap().remove("hole");
            s["lands"]["inner"] = json!("none");
            s["lands"]["opposite_side"] = json!("none");
        },
        true,
    )
    .unwrap();
}

/// A hole with the given drilled and tool sizes.
fn drilled(shape: HoleShape, plating: Plating, drilled: Option<DrilledSize>, tool: Option<i64>) -> Hole {
    let length_nm = (shape != HoleShape::Circle).then_some(2_000_000);
    Hole { shape, length_nm, drilled, tool: tool.map(|size_nm| ToolSize { size_nm }), ..Hole::circle(1_000_000, plating) }
}

/// Every finding has its name; equal sizes and absent extras report nothing.
#[test]
fn hole_findings_name_every_case() {
    let size = |width_nm, length_nm| Some(DrilledSize { width_nm, length_nm, tolerance: None });
    let wide_rect = Hole {
        shape: HoleShape::Rect,
        width_nm: 2_000_000,
        length_nm: Some(1_000_000),
        tool: Some(ToolSize { size_nm: 1_000_001 }),
        ..Hole::circle(2_000_000, Plating::Plated)
    };
    let wide_rect_drilled = Hole {
        drilled: Some(DrilledSize { width_nm: 2_100_000, length_nm: Some(1_100_000), tolerance: None }),
        tool: Some(ToolSize { size_nm: 1_100_001 }),
        ..wide_rect.clone()
    };
    let cases = [
        (drilled(HoleShape::Circle, Plating::Plated, None, Some(0)), finding::EXTRA_SIZE_NOT_POSITIVE),
        (drilled(HoleShape::Circle, Plating::Plated, size(-1, None), None), finding::EXTRA_SIZE_NOT_POSITIVE),
        (
            drilled(
                HoleShape::Circle,
                Plating::Plated,
                Some(DrilledSize { width_nm: 1_000_000, length_nm: None, tolerance: Some(Tolerance { plus_nm: -1, minus_nm: 0 }) }),
                None,
            ),
            finding::TOLERANCE_NEGATIVE,
        ),
        (drilled(HoleShape::Obround, Plating::Plated, size(1_000_000, None), None), finding::DRILLED_LENGTH_MISSING),
        (drilled(HoleShape::Rect, Plating::Plated, size(1_000_000, None), None), finding::DRILLED_LENGTH_MISSING),
        (drilled(HoleShape::Circle, Plating::Plated, size(1_000_000, Some(1_000_000)), None), finding::DRILLED_LENGTH_NOT_ALLOWED),
        (drilled(HoleShape::Obround, Plating::Plated, size(2_100_000, Some(2_050_000)), None), finding::DRILLED_LENGTH_BELOW_WIDTH),
        (drilled(HoleShape::Circle, Plating::Plated, size(999_999, None), None), finding::DRILLED_BELOW_FINISHED),
        (drilled(HoleShape::Obround, Plating::Plated, size(1_000_000, Some(1_999_999)), None), finding::DRILLED_BELOW_FINISHED),
        (drilled(HoleShape::Circle, Plating::NonPlated, size(1_000_001, None), None), finding::DRILLED_NOT_EQUAL_FINISHED),
        (drilled(HoleShape::Obround, Plating::NonPlated, size(1_000_000, Some(2_000_001)), None), finding::DRILLED_NOT_EQUAL_FINISHED),
        (drilled(HoleShape::Obround, Plating::Plated, None, Some(1_000_001)), finding::SLOT_TOOL_WIDER_THAN_CUT),
        (wide_rect, finding::SLOT_TOOL_WIDER_THAN_CUT),
        (wide_rect_drilled, finding::SLOT_TOOL_WIDER_THAN_CUT),
    ];
    for (hole, code) in cases {
        hole.validate().unwrap();
        let found = hole.findings("pad 7");
        assert!(found.iter().any(|f| f.code == code && f.hole == "pad 7"), "{code} missing from {found:?}");
        let severity = if code == finding::SLOT_TOOL_WIDER_THAN_CUT { Severity::Warning } else { Severity::Blocking };
        assert!(found.iter().filter(|f| f.code == code).all(|f| f.severity == severity));
    }
    let invalid_cut = drilled(HoleShape::Obround, Plating::Plated, size(0, Some(2_000_000)), Some(1_000_000)).findings("pad 7");
    assert!(invalid_cut.iter().any(|f| f.code == finding::EXTRA_SIZE_NOT_POSITIVE));
    assert!(invalid_cut.iter().all(|f| f.code != finding::SLOT_TOOL_WIDER_THAN_CUT));
    for hole in [
        drilled(HoleShape::Circle, Plating::Plated, None, None),
        drilled(HoleShape::Circle, Plating::Plated, size(1_000_000, None), Some(1_000_000)),
        drilled(HoleShape::Obround, Plating::Plated, size(1_000_000, Some(2_000_000)), Some(1_000_000)),
        drilled(HoleShape::Rect, Plating::Plated, size(1_100_000, Some(2_100_000)), Some(1_100_000)),
        drilled(HoleShape::Circle, Plating::NonPlated, size(1_000_000, None), None),
        drilled(HoleShape::Obround, Plating::NonPlated, size(1_000_000, Some(2_000_000)), Some(900_000)),
    ] {
        assert!(hole.findings("pad 7").is_empty());
    }
}

/// A finding never stops a library from opening or keeping its bytes.
#[test]
fn failing_drilled_size_still_loads_and_keeps_bytes() {
    let mut value = full_definition();
    value["pad_stacks"][0]["stack"]["hole"]["drilled"] = json!({"width_nm":900_000});
    value["pad_stacks"][3]["stack"]["hole"]["drilled"] = json!({"width_nm":3_000_000});
    let definition = read(&value).unwrap();
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(write_saved(&read_saved(&bytes).unwrap()).unwrap(), bytes);
    let found: Vec<_> = definition.hole_findings().into_iter().map(|f| (f.code, f.hole)).collect();
    assert_eq!(
        found,
        [(finding::DRILLED_BELOW_FINISHED, String::from("pad 2")), (finding::DRILLED_NOT_EQUAL_FINISHED, String::from("mechanical hole 1"))]
    );
}

/// Projects and boards refuse unsupported stacks. The footprint editor refuses any stack it
/// cannot round-trip.
#[test]
fn projects_and_editor_refuse_pad_stacks() {
    use crate::{ASSIGN_FOOTPRINT, PLACE_SYMBOL, Session};
    let value = full_definition();
    let definition = read(&value).unwrap();
    let error = crate::authoring::Item::from_footprint(&definition).unwrap_err();
    assert!(error.contains("cannot be edited here yet"), "{error}");

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":"stack-fixture","name":"Pad stack fixture","license":definition.license});
    s.execute(
        "library.load_source",
        &json!({"source":"stack-fixture","documents":{"library.json":manifest.to_string(),"footprints/header-1x02-254.json":value.to_string()}}),
    )
    .unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    let revision = s.revision();
    let error = s
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":"stack-fixture","definition":definition.id,"definition_revision":definition.revision,
                "mapping":{"1":"1","2":"2"},"expected_revision":revision}),
        )
        .unwrap_err();
    assert!(error.to_string().contains("cannot be used in projects or boards yet"), "{error}");
    assert_eq!(s.revision(), revision);
}

/// The first three fixtures: a surface pad, a plated through-hole pad whose lands differ by
/// layer purpose and on one inner layer, and a non-plated mechanical hole.
fn first_fixtures() -> Value {
    let mut value: Value = serde_json::from_str(HEADER).unwrap();
    value["format"] = json!(CURRENT_FORMAT);
    value["library"] = json!("stack-fixture");
    value["pads"] = json!([]);
    value["pad_stacks"] = json!([
        {"number":"1","center":{"x_nm":-2_540_000,"y_nm":0},"stack":{
            "lands":{"component_side":{"shape":"rect","size_x_nm":600_000,"size_y_nm":500_000},"inner":"none","opposite_side":"none"},
            "mask":{"component_side":{"mode":"expansion","expansion_nm":50_000,"from":"pad"}},
            "paste":{"component_side":{"mode":"expansion","expansion_nm":-25_000,"from":"pad"}}}},
        {"number":"2","center":{"x_nm":0,"y_nm":0},"stack":{
            "hole":{"shape":"circle","width_nm":1_000_000,"plating":"plated"},
            "lands":{"component_side":{"shape":"rect","size_x_nm":1_800_000,"size_y_nm":1_800_000},
                "inner":{"shape":"circle","size_x_nm":1_400_000,"size_y_nm":1_400_000},
                "opposite_side":{"shape":"oval","size_x_nm":1_800_000,"size_y_nm":2_400_000},
                "inner_by_index":[{"index":2,"land":"none"}]}}},
        {"center":{"x_nm":3_810_000,"y_nm":0},"stack":{
            "hole":{"shape":"circle","width_nm":3_200_000,"plating":"non_plated"},
            "lands":{"component_side":"none","inner":"none","opposite_side":"none"}}}
    ]);
    value
}

/// The land shape and its size, or None for a rule.
fn land_size(land: &Land) -> Option<(LandKind, Option<i64>, Option<i64>)> {
    match land {
        Land::Shape(shape) => Some((shape.shape, shape.size_x_nm, shape.size_y_nm)),
        Land::Rule(_) => None,
    }
}

/// The board admits only the supported single-land subset, while the editor still protects
/// every explicit stack from a lossy open/edit. These records remain valid library data.
#[test]
fn single_land_project_use_refuses_unimplemented_stack_features() {
    let mut value = first_fixtures();
    value["pad_stacks"].as_array_mut().unwrap().truncate(1);
    let supported = read(&value).unwrap();
    supported.check_project_use().unwrap();
    assert_eq!(supported.board_pads().count(), 1);
    assert!(crate::authoring::Item::from_footprint(&supported).unwrap_err().contains("cannot be edited here yet"));
    // Component-side suppression is part of the subset; it keeps the land on the board.
    for material in ["mask", "paste"] {
        let mut none = value.clone();
        none["pad_stacks"][0]["stack"][material] = json!({"component_side":{"mode":"none"}});
        let definition = read(&none).unwrap();
        definition.check_project_use().unwrap();
        assert_eq!(definition.board_pads().count(), 1, "{material}");
    }
    let rejected: [fn(&mut Value); 9] = [
        |stack| stack["lands"]["component_side"]["offset_x_nm"] = json!(1),
        |stack| stack["lands"]["component_side"]["rotation_mdeg"] = json!(1),
        |stack| stack["mask"]["opposite_side"] = json!({"mode":"expansion","expansion_nm":1}),
        |stack| stack["mask"]["opposite_side"] = json!({"mode":"none"}),
        |stack| stack["paste"]["opposite_side"] = json!({"mode":"none"}),
        |stack| stack["lands"]["component_side"] = polygon(3),
        |stack| stack["template"] = json!({"library":"local","id":"plain","revision":1}),
        |stack| stack["unconnected_inner"] = json!("none"),
        |stack| stack["thermal"] = json!([{"purpose":"component_side","connect":"direct"}]),
    ];
    for change in rejected {
        let mut unsupported = value.clone();
        change(&mut unsupported["pad_stacks"][0]["stack"]);
        let definition = read(&unsupported).unwrap();
        let error = definition.check_project_use().unwrap_err();
        assert!(error.contains("cannot be used in projects or boards yet"), "{error}");
        assert_eq!(definition.board_pads().count(), 0);
    }
}

/// Each first fixture round-trips through the saved file and reads back as the same record.
#[test]
fn first_fixtures_round_trip_as_records() {
    let definition = read(&first_fixtures()).unwrap();
    let bytes = write_saved(&definition).unwrap();
    assert_eq!(read(&serde_json::from_slice(&bytes).unwrap()).unwrap(), definition);
    assert_eq!(write_saved(&read_saved(&bytes).unwrap()).unwrap(), bytes);
    assert!(std::str::from_utf8(&bytes).unwrap().contains(CURRENT_FORMAT));
    assert!(definition.hole_findings().is_empty(), "{:?}", definition.hole_findings());
    let stacks = definition.pad_stacks();
    assert_eq!(stacks.len(), 3);

    let smd = &stacks[0];
    assert_eq!(smd.number.as_deref(), Some("1"));
    assert_eq!(smd.center, Point { x_nm: -2_540_000, y_nm: 0 });
    assert!(smd.stack.hole.is_none());
    assert_eq!(land_size(&smd.stack.lands.component_side), Some((LandKind::Rect, Some(600_000), Some(500_000))));
    assert_eq!(smd.stack.lands.inner, Land::Rule(LandRule::None));
    assert_eq!(smd.stack.lands.opposite_side, Land::Rule(LandRule::None));
    assert_ne!(smd.stack.mask, Openings::default());
    assert_ne!(smd.stack.paste, Openings::default());

    let through = &stacks[1];
    assert_eq!(through.number.as_deref(), Some("2"));
    let hole = through.stack.hole.as_ref().unwrap();
    assert_eq!((hole.shape, hole.width_nm, hole.plating), (HoleShape::Circle, 1_000_000, Plating::Plated));
    assert_eq!(land_size(&through.stack.lands.component_side), Some((LandKind::Rect, Some(1_800_000), Some(1_800_000))));
    assert_eq!(land_size(&through.stack.lands.inner), Some((LandKind::Circle, Some(1_400_000), Some(1_400_000))));
    assert_eq!(land_size(&through.stack.lands.opposite_side), Some((LandKind::Oval, Some(1_800_000), Some(2_400_000))));
    assert_eq!(through.stack.lands.inner_by_index, [IndexedLand { index: 2, land: Land::Rule(LandRule::None) }]);

    let mechanical = &stacks[2];
    assert_eq!(mechanical.number, None);
    let hole = mechanical.stack.hole.as_ref().unwrap();
    assert_eq!((hole.shape, hole.width_nm, hole.plating), (HoleShape::Circle, 3_200_000, Plating::NonPlated));
    assert_eq!(mechanical.stack.lands, Lands::none());

    // Each fixture is also a valid record on its own, and a changed land is a different record.
    for stacked in &stacks {
        stacked.stack.validate(stacked.number.is_some()).unwrap();
        let text = serde_json::to_string(&stacked.stack).unwrap();
        assert_eq!(serde_json::from_str::<PadStack>(&text).unwrap(), stacked.stack);
    }
    let mut changed = first_fixtures();
    changed["pad_stacks"][1]["stack"]["lands"]["inner"] = json!("same");
    assert_ne!(read(&changed).unwrap(), definition);
}

/// An empty nested list is refused, as in the schema: omitting the field is its only encoding.
#[test]
fn empty_nested_lists_are_refused() {
    let omit = "an empty list is written by omitting the field";
    let untagged = "did not match any variant of untagged enum Land";
    let cases: [(Edit<'_>, &str); 7] = [
        (&|s| s["thermal"] = json!([]), omit),
        (&|s| s["lands"]["inner_by_index"] = json!([]), omit),
        (&|s| s["hole"]["counterbore"] = json!([]), omit),
        (&|s| s["hole"]["countersink"] = json!([]), omit),
        (&|s| s["mask"] = json!({"component_side":{"mode":"rule","shapes":[]}}), omit),
        (&|s| s["lands"]["inner"] = json!({"shape":"rect","size_x_nm":1_400_000,"size_y_nm":1_400_000,"vertices":[]}), untagged),
        (&|s| s["lands"]["inner"] = json!({"shape":"rect","size_x_nm":1_400_000,"size_y_nm":1_400_000,"chamfered_corners":[]}), untagged),
    ];
    for (index, (change, expected)) in cases.iter().enumerate() {
        let error = with(change, true).err().unwrap_or_default();
        assert!(error.contains(*expected), "case {index}: expected {expected}, got {error:?}");
    }
    // The saved file refuses them too, rather than dropping the list on the next save.
    let mut value = first_fixtures();
    value["pad_stacks"][1]["stack"]["thermal"] = json!([]);
    assert!(read(&value).unwrap_err().contains(omit));
}

/// Format 14 coexists with formats 8 and 9: each keeps its own pad-stack encoding, format 14
/// allows artwork-only footprints just like format 7, and legacy format 8/9 overrides project
/// through `pad_stacks()`.
#[test]
fn formats_eight_nine_and_fourteen_coexist() {
    use crate::board::definition::{LAYER_PADSTACK_FORMAT, MIXED_HOLES_FORMAT, NPTH_FORMAT, ORIENTATION_FORMAT, PADSTACK_FORMAT, SLOT_FORMAT};

    let validate_all = |definition: &FootprintDefinition| {
        for stacked in definition.pad_stacks() {
            stacked.stack.validate(stacked.number.is_some()).unwrap();
        }
    };

    // Formats 4, 5, 6 and 7 all project valid stacks too.
    let hole = json!({"center": {"x_nm": 0, "y_nm": 4_000_000}, "diameter_nm": 2_000_000});
    let mut v4: Value = serde_json::from_str(HEADER).unwrap();
    v4["format"] = json!(NPTH_FORMAT);
    v4["non_plated_holes"] = json!([hole]);
    validate_all(&read(&v4).unwrap());

    let mut v5: Value = serde_json::from_str(HEADER).unwrap();
    v5["format"] = json!(SLOT_FORMAT);
    v5["pads"][0].as_object_mut().unwrap().remove("drill_nm");
    v5["pads"][0]["plated_slot"] = json!({"width_nm": 600_000, "length_nm": 1_200_000, "rotation_mdeg": 0});
    validate_all(&read(&v5).unwrap());

    let mut v6 = v5.clone();
    v6["format"] = json!(MIXED_HOLES_FORMAT);
    v6["non_plated_holes"] = json!([hole]);
    validate_all(&read(&v6).unwrap());

    let mut v7 = v6.clone();
    v7["format"] = json!(ORIENTATION_FORMAT);
    v7["orientation"] = json!({"polarized": true, "pin_1": "1"});
    validate_all(&read(&v7).unwrap());

    let opposite = json!({"width_nm":2_500_000,"height_nm":2_500_000,"rotation":25,"shape":"rectangle"});
    let mut v8: Value = serde_json::from_str(HEADER).unwrap();
    v8["format"] = json!(PADSTACK_FORMAT);
    v8["pads"][0]["opposite_copper"] = opposite.clone();
    let def8 = read(&v8).unwrap();
    validate_all(&def8);
    assert_eq!(land_size(&def8.pad_stacks()[0].stack.lands.opposite_side), Some((LandKind::Rect, Some(2_500_000), Some(2_500_000))));
    let mut v8_with_stacks = v8.clone();
    v8_with_stacks["pad_stacks"] = full_stacks();
    assert!(read(&v8_with_stacks).unwrap_err().contains("pad stacks need the pad-stack footprint format"));
    let mut v14_with_v8 = v8.clone();
    v14_with_v8["format"] = json!(CURRENT_FORMAT);
    assert!(read(&v14_with_v8).unwrap_err().contains("footprint format does not match its authored pad stack"));

    let mut v9: Value = serde_json::from_str(HEADER).unwrap();
    v9["format"] = json!(LAYER_PADSTACK_FORMAT);
    v9["pads"][0]["pad_stack"] = json!({
        "copper": [{"layer": {"side": "inner", "index": 2}, "feature": {"kind": "omitted"}}],
        "opposite_mask": {"kind": "omitted"}
    });
    let def9 = read(&v9).unwrap();
    validate_all(&def9);
    let projected = &def9.pad_stacks()[0].stack;
    assert_eq!(projected.lands.inner_by_index, [IndexedLand { index: 2, land: Land::Rule(LandRule::None) }]);
    assert_eq!(projected.mask.opposite_side.mode, OpeningMode::None);

    // Format 9 mounting override preserves the shared base land on unlisted inner/opposite layers.
    let mut v9_mount_shape: Value = serde_json::from_str(HEADER).unwrap();
    v9_mount_shape["format"] = json!(LAYER_PADSTACK_FORMAT);
    v9_mount_shape["pads"][0]["pad_stack"] = json!({
        "copper": [{
            "layer": {"side": "mounting"},
            "feature": {"kind": "shape", "land": {
                "geometry": {"width_nm": 2_200_000, "height_nm": 2_000_000, "rotation": 0, "shape": "rectangle"},
                "offset": {"x_nm": 0, "y_nm": 0}
            }}
        }]
    });
    let def9_mount_shape = read(&v9_mount_shape).unwrap();
    validate_all(&def9_mount_shape);
    let stack_ms = &def9_mount_shape.pad_stacks()[0].stack;
    assert_eq!(land_size(&stack_ms.lands.component_side), Some((LandKind::Rect, Some(2_200_000), Some(2_000_000))));
    assert_eq!(land_size(&stack_ms.lands.inner), Some((LandKind::Rect, Some(1_700_000), Some(1_700_000))));
    assert_eq!(land_size(&stack_ms.lands.opposite_side), Some((LandKind::Rect, Some(1_700_000), Some(1_700_000))));
    assert_eq!(land_size(&stack_ms.unconnected_inner), Some((LandKind::Rect, Some(1_700_000), Some(1_700_000))));

    // Format 9 mounting omission on a plated through-hole pad keeps base land on unlisted layers
    // and projects a valid numbered PadStack.
    let mut v9_mount_omit_th: Value = serde_json::from_str(HEADER).unwrap();
    v9_mount_omit_th["format"] = json!(LAYER_PADSTACK_FORMAT);
    v9_mount_omit_th["pads"][0]["pad_stack"] = json!({
        "copper": [{"layer": {"side": "mounting"}, "feature": {"kind": "omitted"}}]
    });
    let def9_mount_omit_th = read(&v9_mount_omit_th).unwrap();
    validate_all(&def9_mount_omit_th);
    let stack_th = &def9_mount_omit_th.pad_stacks()[0].stack;
    assert_eq!(stack_th.lands.component_side, Land::Rule(LandRule::None));
    assert_eq!(land_size(&stack_th.lands.inner), Some((LandKind::Rect, Some(1_700_000), Some(1_700_000))));
    assert_eq!(land_size(&stack_th.lands.opposite_side), Some((LandKind::Rect, Some(1_700_000), Some(1_700_000))));

    // Format 9 mounting omission on a surface pad with an explicit mask shape projects validly.
    let mut v9_mount_omit_smd: Value = serde_json::from_str(RESISTOR).unwrap();
    v9_mount_omit_smd["format"] = json!(LAYER_PADSTACK_FORMAT);
    v9_mount_omit_smd["pads"][0]["pad_stack"] = json!({
        "copper": [{"layer": {"side": "mounting"}, "feature": {"kind": "omitted"}}],
        "mounting_mask": {"kind": "shape", "land": {
            "geometry": {"width_nm": 600_000, "height_nm": 600_000, "rotation": 0, "shape": "rectangle"},
            "offset": {"x_nm": 0, "y_nm": 0}
        }}
    });
    let def9_mount_omit_smd = read(&v9_mount_omit_smd).unwrap();
    validate_all(&def9_mount_omit_smd);
    let stack_smd = &def9_mount_omit_smd.pad_stacks()[0].stack;
    assert_eq!(stack_smd.lands.component_side, Land::Rule(LandRule::None));
    assert_eq!(stack_smd.mask.component_side.mode, OpeningMode::Shapes);

    // Self-referential component_side="same" and bare copper-less surface pads remain refused.
    assert!(with(|s| s["lands"]["component_side"] = json!("same"), true).unwrap_err().contains("component_side cannot be same"));
    assert!(
        with(
            |s| {
                s.as_object_mut().unwrap().remove("hole");
                s["lands"] = json!({"component_side": "none", "inner": "none", "opposite_side": "none"});
            },
            true
        )
        .unwrap_err()
        .contains("a pad needs copper or an explicit opening")
    );

    let mut v9_with_stacks = v9.clone();
    v9_with_stacks["pad_stacks"] = full_stacks();
    assert!(read(&v9_with_stacks).unwrap_err().contains("pad stacks need the pad-stack footprint format"));
    let mut v22_with_v9 = v9.clone();
    v22_with_v9["format"] = json!(CURRENT_FORMAT);
    validate_all(&read(&v22_with_v9).unwrap());
    let mut v7_with_v9 = v9.clone();
    v7_with_v9["format"] = json!(ORIENTATION_FORMAT);
    assert!(read(&v7_with_v9).unwrap_err().contains("footprint format does not match its authored pad stack"));

    let mut artwork_only: Value = serde_json::from_str(RESISTOR).unwrap();
    artwork_only["format"] = json!(CURRENT_FORMAT);
    artwork_only["pads"] = json!([]);
    read(&artwork_only).unwrap();
    let mut empty = artwork_only.clone();
    empty.as_object_mut().unwrap().remove("silkscreen");
    empty.as_object_mut().unwrap().remove("artwork");
    assert!(read(&empty).unwrap_err().contains("invalid footprint identity, metadata, pad identities or rectangle geometry"));
}
