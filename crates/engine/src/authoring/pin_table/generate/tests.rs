use super::*;
use crate::authoring::{
    Action, EXACT_SYMBOL_FORMAT, Item, Kind, MULTI_UNIT_FORMAT, PIN_FUNCTION_FORMAT, Primitive, SHARED_CONTACT_FORMAT, Session as Editor,
    pin_table::{Delimiter, estimate_unit_body_nm, preview},
};
use std::collections::BTreeMap;

const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

/// A synthetic table of `units` units; each unit carries `per_side[i]` pins on side `SIDES[i]`.
fn table(units: usize, per_side: [usize; 4]) -> String {
    let mut csv = String::from("Number,Name,Type,Unit,Side\n");
    let mut number = 0;
    for unit in 1..=units {
        for (side, count) in SIDES.iter().zip(per_side) {
            for _ in 0..count {
                number += 1;
                let etype = match number % 4 {
                    0 => "power_in",
                    1 => "input",
                    2 => "output",
                    _ => "I/O",
                };
                csv.push_str(&format!("{number},SIG_{number}/ALT,{etype},bank-{unit},{side}\n"));
            }
        }
    }
    csv
}

/// The validated pins of a synthetic table, through the same preview and staging path the
/// dialog uses.
fn planned(csv: &str) -> Vec<PlannedPin> {
    let result = preview(csv, Delimiter::Comma, true, None);
    assert!(result.can_accept(), "{:?}", result.findings);
    result.into_import_plan(0).unwrap().pins
}

/// Pins and body rectangle of one unit drawing.
fn unit_parts(objects: &BTreeMap<u64, Primitive>) -> (Vec<&Primitive>, (Point, Point)) {
    let pins: Vec<_> = objects.values().filter(|object| matches!(object, Primitive::Pin { .. })).collect();
    let bodies: Vec<_> = objects
        .values()
        .filter_map(|object| match object {
            Primitive::Rectangle { min, max } => Some((*min, *max)),
            _ => None,
        })
        .collect();
    assert_eq!(bodies.len(), 1);
    (pins, bodies[0])
}

/// An accepted 256-pin table creates 4 units of 64 pins in one undo step, with every
/// pin on its stated side, pointing into its unit's body, and with its stated electrical type.
#[test]
fn accepted_256_pin_table_creates_4_units_of_64_pins_on_stated_sides_and_types() {
    let pins = planned(&table(4, [16, 16, 16, 16]));
    assert_eq!(pins.len(), 256);
    let by_number: BTreeMap<_, _> = pins.iter().map(|pin| (pin.number.clone(), pin.clone())).collect();

    let original = Item::new(Kind::Symbol).unwrap();
    let mut editor = Editor::new(original.clone(), false).unwrap();
    let revision = editor.execute(editor.revision(), Action::GenerateFromPinTable { pins: pins.clone() }).unwrap();
    let item = editor.snapshot();

    assert_eq!(item.unit, "bank-1");
    assert_eq!(item.format, MULTI_UNIT_FORMAT);
    assert_eq!(item.unit_order, ["bank-1", "bank-2", "bank-3", "bank-4"]);
    let drawings: Vec<_> = std::iter::once((&item.unit, &item.objects)).chain(item.other_units.iter()).collect();
    assert_eq!(drawings.len(), 4);
    for (unit, objects) in drawings {
        let (unit_pins, (min, max)) = unit_parts(objects);
        assert_eq!(unit_pins.len(), 64, "{unit}");
        let mut per_side = BTreeMap::new();
        for pin in unit_pins {
            let Primitive::Pin { number, name, electrical_type, alternates, at, appearance, .. } = pin else {
                panic!("expected pin primitive");
            };
            assert!(alternates.is_empty());
            let stated = &by_number[number];
            assert_eq!(&stated.unit, unit);
            assert_eq!(*electrical_type, stated.electrical_type);
            assert_eq!(name, &stated.name);
            let appearance = appearance.as_ref().unwrap();
            let end = appearance.end(*at);
            assert_eq!(appearance.orientation, stated.side.lead_orientation());
            // The connection point lies outside the body on the stated side and the lead ends on it.
            let on_side = match stated.side {
                PinSide::Left => at.x_nm < min.x_nm && end.x_nm == min.x_nm && (min.y_nm..=max.y_nm).contains(&at.y_nm),
                PinSide::Right => at.x_nm > max.x_nm && end.x_nm == max.x_nm && (min.y_nm..=max.y_nm).contains(&at.y_nm),
                PinSide::Top => at.y_nm < min.y_nm && end.y_nm == min.y_nm && (min.x_nm..=max.x_nm).contains(&at.x_nm),
                PinSide::Bottom => at.y_nm > max.y_nm && end.y_nm == max.y_nm && (min.x_nm..=max.x_nm).contains(&at.x_nm),
            };
            assert!(on_side, "pin {number} is not on its {:?} side", stated.side);
            assert_eq!(at.x_nm % GRID_NM, 0);
            assert_eq!(at.y_nm % GRID_NM, 0);
            assert!(at.x_nm.abs() <= MAX_PIN_OFFSET_NM && at.y_nm.abs() <= MAX_PIN_OFFSET_NM);
            *per_side.entry(stated.side).or_insert(0) += 1;
        }
        assert_eq!(per_side.values().copied().collect::<Vec<_>>(), [16, 16, 16, 16]);
    }

    // The native symbol reads back with 4 units and every terminal once; save and reopen keep it.
    let symbol = item.symbol().unwrap();
    assert_eq!(symbol.units.len(), 4);
    assert!(symbol.units.iter().all(|unit| unit.pins().len() == 64));
    assert_eq!(Item::decode(&item.encode().unwrap()).unwrap().native().unwrap(), item.native().unwrap());

    // One undo step restores the starting symbol exactly.
    editor.execute(revision, Action::Undo).unwrap();
    assert_eq!(editor.snapshot().native().unwrap(), original.native().unwrap());
    assert!(!editor.can_undo());
}

/// A small unit uses the 2.54 mm pitch and leads; a single-unit table keeps a single-unit symbol.
#[test]
fn small_unit_uses_standard_pitch_and_single_unit_symbol() {
    let pins = planned(&table(1, [3, 2, 1, 0]));
    let units = layout_units(&pins).unwrap();
    assert_eq!(units.len(), 1);
    let unit = &units[0];
    assert!(unit.pins.iter().all(|pin| pin.appearance.length_nm == 2 * GRID_NM));
    let left: Vec<_> = unit.pins.iter().filter(|pin| pin.side == PinSide::Left).map(|pin| pin.at.y_nm).collect();
    assert_eq!(left, [-2 * GRID_NM, 0, 2 * GRID_NM]);
    assert_eq!(unit.pins.iter().map(|pin| pin.number.as_str()).collect::<Vec<_>>(), ["1", "2", "3", "4", "5", "6"]);

    let mut editor = Editor::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::GenerateFromPinTable { pins }).unwrap();
    let item = editor.snapshot();
    assert_eq!(item.unit, "bank-1");
    assert!(item.other_units.is_empty());
    assert!(item.unit_order.is_empty());
    assert_eq!(item.symbol().unwrap().units.len(), 1);
}

/// Rebuilding multiple units preserves the editor format and the corresponding native format
/// of symbols already using alternate functions, exact graphics, or shared contacts.
#[test]
fn generation_preserves_existing_symbol_formats() {
    for (format, native_format) in [
        (PIN_FUNCTION_FORMAT, crate::library::SYMBOL_FORMAT_V5),
        (EXACT_SYMBOL_FORMAT, crate::library::SYMBOL_FORMAT_V6),
        (SHARED_CONTACT_FORMAT, crate::library::SYMBOL_FORMAT_V7),
    ] {
        let mut original = Item::new(Kind::Symbol).unwrap();
        original.format = format.into();
        let mut editor = Editor::new(original, false).unwrap();
        let pins = planned(&table(2, [1, 1, 0, 0]));
        editor.execute(editor.revision(), Action::GenerateFromPinTable { pins }).unwrap();
        let generated = editor.snapshot();
        assert_eq!(generated.format, format);
        assert_eq!(generated.native().unwrap()["format"], native_format);
        assert_eq!(generated.symbol().unwrap().units.len(), 2);
    }
}

/// Capacity per side: 17 pins fit beside occupied neighbouring sides and 18 don't; a lone pair
/// of opposite sides holds 21 pins and refuses 22. The refusal names the unit and side.
#[test]
fn side_capacity_accepts_the_last_fitting_count_and_refuses_the_next() {
    assert!(layout_units(&planned(&table(1, [17, 17, 17, 17]))).is_ok());
    let crowded = layout_units(&planned(&table(1, [18, 1, 1, 1]))).unwrap_err();
    assert!(crowded.contains("Unit 'bank-1' has 18 pins on its left side"), "{crowded}");

    assert!(layout_units(&planned(&table(1, [21, 21, 0, 0]))).is_ok());
    assert!(layout_units(&planned(&table(1, [0, 0, 21, 0]))).is_ok());
    let lone = layout_units(&planned(&table(1, [0, 22, 0, 0]))).unwrap_err();
    assert!(lone.contains("22 pins on its right side"), "{lone}");

    // The preview reports the same refusal before anything is staged or generated.
    let result = preview(&table(1, [18, 1, 1, 1]), Delimiter::Comma, true, None);
    assert!(result.can_accept());
    assert_eq!(result.generation_error(), Some(crowded));
    let reply = result.to_json();
    assert_eq!(reply["can_generate"], false);
    assert!(reply["generation_error"].as_str().is_some_and(|text| text.contains("18 pins")));
    let fitting = preview(&table(1, [17, 17, 17, 17]), Delimiter::Comma, true, None).to_json();
    assert_eq!(fitting["can_generate"], true);
    assert_eq!(fitting["generation_error"], serde_json::Value::Null);
}

/// Refused generation leaves the document, its revision and its history unchanged.
#[test]
fn refused_generation_is_atomic() {
    let mut editor = Editor::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let before = editor.snapshot();
    let start = editor.revision();
    let pins = planned(&table(1, [2, 0, 0, 0]));

    let mut duplicate = pins.clone();
    duplicate[1].number = duplicate[0].number.clone();
    let mut bad_unit = pins.clone();
    bad_unit[0].unit = "Bank 1".into();
    let mut long_name = pins.clone();
    long_name[0].name = Some("N".repeat(MAX_PIN_NAME_CHARS + 1));
    let mut many_units = Vec::new();
    for unit in 0..=MAX_UNITS {
        let mut pin = pins[0].clone();
        pin.number = format!("{}", unit + 1);
        pin.unit = format!("u{unit}");
        many_units.push(pin);
    }
    for (pins, expected) in [
        (Vec::new(), "at least one pin"),
        (duplicate, "appears more than once"),
        (bad_unit, "must be 1 to 64 lowercase"),
        (long_name, "name must be 1 to 32"),
        (many_units, "at most 32 units"),
        (planned(&table(1, [0, 0, 0, 22])), "22 pins on its bottom side"),
    ] {
        let error = editor.execute(start, Action::GenerateFromPinTable { pins }).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(editor.revision(), start);
        assert_eq!(editor.snapshot(), before);
        assert!(!editor.can_undo());
    }

    let mut footprint = Editor::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let footprint_start = footprint.revision();
    let error = footprint.execute(footprint_start, Action::GenerateFromPinTable { pins }).unwrap_err();
    assert!(error.contains("requires a symbol document"), "{error}");
    assert_eq!(footprint.revision(), footprint_start);
}

/// The action travels as JSON the same way from the dialog and from live commands.
#[test]
fn generate_action_round_trips_as_json() {
    let pins = planned(&table(2, [1, 1, 0, 0]));
    let value = serde_json::to_value(Action::GenerateFromPinTable { pins: pins.clone() }).unwrap();
    assert_eq!(value["operation"], "generate_from_pin_table");
    assert_eq!(value["pins"][0]["side"], "left");
    let Action::GenerateFromPinTable { pins: decoded } = serde_json::from_value(value).unwrap() else { panic!("generate action expected") };
    assert_eq!(decoded, pins);
}

/// Live wire commands must send each pin as an object with known fields and valid enums.
#[test]
fn generate_action_rejects_malformed_pin_json() {
    let valid =
        r#"{"operation":"generate_from_pin_table","pins":[{"number":"1","name":"VCC","electrical_type":"power_in","unit":"main","side":"left"}]}"#;
    let Action::GenerateFromPinTable { pins } = serde_json::from_str::<Action>(valid).unwrap() else { panic!("generate action expected") };
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].number, "1");

    for (label, raw, expected) in [
        (
            "unknown field",
            r#"{"operation":"generate_from_pin_table","pins":[{"number":"1","name":"VCC","electrical_type":"power_in","unit":"main","side":"left","extra":1}]}"#,
            "unknown field",
        ),
        ("positional array", r#"{"operation":"generate_from_pin_table","pins":[["1","VCC","power_in","main","left"]]}"#, "planned pin object"),
        (
            "duplicate key",
            r#"{"operation":"generate_from_pin_table","pins":[{"number":"1","number":"2","name":"VCC","electrical_type":"power_in","unit":"main","side":"left"}]}"#,
            "duplicate field",
        ),
        (
            "invalid side",
            r#"{"operation":"generate_from_pin_table","pins":[{"number":"1","name":"VCC","electrical_type":"power_in","unit":"main","side":"diagonal"}]}"#,
            "unknown variant",
        ),
        (
            "invalid electrical_type",
            r#"{"operation":"generate_from_pin_table","pins":[{"number":"1","name":"VCC","electrical_type":"magic","unit":"main","side":"left"}]}"#,
            "unknown variant",
        ),
        (
            "missing required field",
            r#"{"operation":"generate_from_pin_table","pins":[{"number":"1","name":"VCC","electrical_type":"power_in","side":"left"}]}"#,
            "missing field",
        ),
    ] {
        let error = serde_json::from_str::<Action>(raw).unwrap_err().to_string();
        assert!(error.contains(expected), "{label}: {error}");
    }
}

/// The JSON of one generated unit drawing, as the headless draft states it: its pins in object
/// order without their side, and its body rectangle.
fn drawing_json(objects: &BTreeMap<u64, Primitive>) -> (Vec<serde_json::Value>, serde_json::Value) {
    let (pins, (min, max)) = unit_parts(objects);
    let pins = pins
        .into_iter()
        .map(|pin| {
            let Primitive::Pin { number, name, electrical_type, at, appearance, .. } = pin else {
                panic!("expected pin primitive");
            };
            serde_json::json!({"number": number, "name": name, "electrical_type": electrical_type, "at": at, "appearance": appearance})
        })
        .collect();
    (pins, serde_json::json!({"min": min, "max": max}))
}

/// Headless `library.generate_symbol_from_pin_table` lays out a 256-pin, 4-unit table as 4 units
/// of 64 pins, equal to the units the editor's Generate symbol creates from the same table, and
/// changes no session state.
#[test]
fn headless_command_drafts_the_same_4_units_of_64_pins_as_generate_symbol() {
    use crate::{Session, library::sources};
    let csv = table(4, [16, 16, 16, 16]);
    let mut session = Session::default();
    let before = session.inspect();
    let reply = session.execute(sources::GENERATE_SYMBOL_FROM_PIN_TABLE, &serde_json::json!({"text": csv})).unwrap();
    assert_eq!(session.inspect(), before);
    assert_eq!(reply["findings"], serde_json::json!([]));
    assert_eq!((reply["pin_count"].as_u64(), reply["unit_count"].as_u64()), (Some(256), Some(4)));
    assert_eq!((reply["created"].as_bool(), reply["saved"].as_bool()), (Some(false), Some(false)));
    let draft = &reply["draft"];
    assert_eq!(draft["default_unit"], "bank-1");
    assert_eq!(draft["unit_order"], serde_json::json!(["bank-1", "bank-2", "bank-3", "bank-4"]));
    let units = draft["units"].as_array().unwrap();
    assert_eq!(units.len(), 4);
    assert!(units.iter().all(|unit| unit["pins"].as_array().map(Vec::len) == Some(64)));

    // The same layout function, through the dialog's preview and staging path.
    let pins = planned(&csv);
    assert_eq!(draft["units"], serde_json::to_value(layout_units(&pins).unwrap()).unwrap());

    // The units the editor's Generate symbol action creates: same pins, positions, leads and bodies.
    let returned = Item::decode(&serde_json::to_vec(&reply["item"]).unwrap()).unwrap();
    let mut original = Item::new(Kind::Symbol).unwrap();
    original.id.clone_from(&returned.id);
    let mut editor = Editor::new(original, false).unwrap();
    editor.execute(editor.revision(), Action::GenerateFromPinTable { pins: pins.clone() }).unwrap();
    let item = editor.snapshot();
    assert_eq!(returned.native().unwrap(), item.native().unwrap());
    assert_eq!(serde_json::json!(item.unit_order), draft["unit_order"]);
    let by_number: BTreeMap<_, _> = pins.iter().map(|pin| (pin.number.as_str(), pin.side)).collect();
    let drawings: Vec<_> = std::iter::once((&item.unit, &item.objects)).chain(item.other_units.iter()).collect();
    for ((unit, objects), drafted) in drawings.into_iter().zip(units) {
        assert_eq!(drafted["unit"], serde_json::json!(unit));
        let (editor_pins, body) = drawing_json(objects);
        assert_eq!(serde_json::json!({"min": drafted["body_min"], "max": drafted["body_max"]}), body, "{unit}");
        let drafted_pins: Vec<_> = drafted["pins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pin| {
                let number = pin["number"].as_str().unwrap();
                assert_eq!(pin["side"], serde_json::json!(by_number[number]), "pin {number}");
                let mut pin = pin.clone();
                pin.as_object_mut().unwrap().remove("side");
                pin
            })
            .collect();
        assert_eq!(drafted_pins, editor_pins, "{unit}");
        // 16 pins on every side need the densest layout: a 1.27 mm pitch and 1.27 mm leads.
        assert_eq!(drafted["pin_pitch_nm"], GRID_NM);
        assert_eq!(drafted["lead_length_nm"], GRID_NM);
        assert!(drafted_pins.iter().all(|pin| pin["appearance"]["length_nm"] == drafted["lead_length_nm"]));
    }
}

/// A table with 32 pins on each side of one unit is refused by the headless command with the
/// same message as the editor, naming the unit and the side; nothing changes.
#[test]
fn headless_command_refuses_32_pins_per_side_naming_the_unit_and_side() {
    use crate::{Session, library::sources};
    let csv = table(1, [32, 32, 32, 32]);
    let expected = layout_units(&planned(&csv)).unwrap_err();
    assert!(expected.contains("Unit 'bank-1' has 32 pins on its bottom side"), "{expected}");
    let mut session = Session::default();
    let before = session.inspect();
    let error = session.execute(sources::GENERATE_SYMBOL_FROM_PIN_TABLE, &serde_json::json!({"text": csv})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert_eq!(error.to_string(), expected);
    assert_eq!(preview(&csv, Delimiter::Auto, true, None).generation_error(), Some(expected));
    assert_eq!(session.inspect(), before);
}

/// A table with findings answers with the same findings as the preview command and no draft.
#[test]
fn headless_command_returns_findings_and_no_draft() {
    use crate::{Session, library::sources};
    let csv = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n1,GND,power_in,main,bottom\n2,SDA,magic,main,left\n";
    let mut session = Session::default();
    let before = session.inspect();
    let params = serde_json::json!({"text": csv});
    let reply = session.execute(sources::GENERATE_SYMBOL_FROM_PIN_TABLE, &params).unwrap();
    let previewed = session.execute(sources::PREVIEW_PIN_TABLE, &params).unwrap();
    assert_eq!(reply["draft"], serde_json::Value::Null);
    assert_eq!(reply["item"], serde_json::Value::Null);
    assert!(reply["findings"].as_array().is_some_and(|findings| findings.len() >= 2), "{reply}");
    assert_eq!(reply["findings"], previewed["findings"]);
    assert_eq!((reply["pin_count"].as_u64(), reply["unit_count"].as_u64()), (Some(0), Some(0)));
    assert_eq!(session.inspect(), before);

    // An empty table carries the preview's empty-table finding, so it has no draft either.
    let empty = session.execute(sources::GENERATE_SYMBOL_FROM_PIN_TABLE, &serde_json::json!({"text": ""})).unwrap();
    assert_eq!(empty["draft"], serde_json::Value::Null);
    assert_eq!(empty["item"], serde_json::Value::Null);
    assert_eq!(empty["findings"].as_array().map(Vec::len), Some(1), "{empty}");
    assert_eq!(session.inspect(), before);
}

/// Multi-unit tables with composed pin numbers like `A1` and `B1` preview, draft headlessly,
/// keep predictable table order along each side, and round-trip through symbol generation,
/// encode/decode, native symbol export, and one Undo step.
#[test]
fn composed_pin_numbers_round_trip_across_units_in_table_order() {
    use crate::{
        Session,
        authoring::pin_table::{ColumnMapping, NumberMapping},
        library::sources,
    };

    let tsv = concat!(
        "Conn\tPin\tName\tType\tUnit\tSide\n",
        "A\t1\tCLK\tinput\tbank-a\tleft\n",
        "A\t2\tDATA\tbidirectional\tbank-a\tleft\n",
        "A\t3\tVDD\tpower_in\tbank-a\ttop\n",
        "A\t4\tGND\tpower_in\tbank-a\ttop\n",
        "B\t1\tTX\toutput\tbank-b\tright\n",
        "B\t2\tRX\tinput\tbank-b\tright\n",
        "B\t3\tEN\tinput\tbank-b\tbottom\n",
        "B\t4\tRST\tinput\tbank-b\tbottom\n",
    );
    let params = serde_json::json!({
        "text": tsv,
        "has_header": true,
        "mapping": {"number": [0, 1], "name": 2, "electrical_type": 3, "unit": 4, "side": 5}
    });

    let mut session = Session::default();
    let before = session.inspect();
    let previewed = session.execute(sources::PREVIEW_PIN_TABLE, &params).unwrap();
    assert_eq!(previewed["can_accept"], true, "{previewed}");
    assert_eq!(previewed["can_generate"], true, "{previewed}");
    assert_eq!(previewed["guessed_columns"], serde_json::json!({}));
    assert_eq!(previewed["rows"][0]["number"], "A1");
    assert_eq!(previewed["rows"][4]["number"], "B1");

    let reply = session.execute(sources::GENERATE_SYMBOL_FROM_PIN_TABLE, &params).unwrap();
    assert_eq!(session.inspect(), before);
    assert_eq!(reply["findings"], serde_json::json!([]));
    assert_eq!(reply["guessed_columns"], serde_json::json!({}));
    assert_eq!(reply["mapping"]["number"], serde_json::json!([0, 1]));
    assert_eq!((reply["pin_count"].as_u64(), reply["unit_count"].as_u64()), (Some(8), Some(2)));
    assert_eq!((reply["created"].as_bool(), reply["saved"].as_bool()), (Some(false), Some(false)));
    assert_eq!(reply["draft"]["unit_order"], serde_json::json!(["bank-a", "bank-b"]));

    // Pins on each side keep table order: top-to-bottom on left/right, left-to-right on top/bottom.
    let units = reply["draft"]["units"].as_array().unwrap();
    let bank_a = units[0]["pins"].as_array().unwrap();
    assert_eq!(bank_a.iter().map(|p| p["number"].as_str().unwrap()).collect::<Vec<_>>(), ["A1", "A2", "A3", "A4"]);
    assert!(bank_a[0]["at"]["y_nm"].as_i64().unwrap() < bank_a[1]["at"]["y_nm"].as_i64().unwrap());
    assert!(bank_a[2]["at"]["x_nm"].as_i64().unwrap() < bank_a[3]["at"]["x_nm"].as_i64().unwrap());

    let bank_b = units[1]["pins"].as_array().unwrap();
    assert_eq!(bank_b.iter().map(|p| p["number"].as_str().unwrap()).collect::<Vec<_>>(), ["B1", "B2", "B3", "B4"]);
    assert!(bank_b[0]["at"]["y_nm"].as_i64().unwrap() < bank_b[1]["at"]["y_nm"].as_i64().unwrap());
    assert!(bank_b[2]["at"]["x_nm"].as_i64().unwrap() < bank_b[3]["at"]["x_nm"].as_i64().unwrap());

    // Stage through the same preview, apply as one undo step, encode/decode and export native symbol.
    let mapping = ColumnMapping {
        number: Some(NumberMapping::Composed(vec![0, 1])),
        number_separator: None,
        name: Some(2),
        electrical_type: Some(3),
        unit: Some(4),
        side: Some(5),
    };
    let pins = preview(tsv, Delimiter::Auto, true, Some(mapping)).into_import_plan(0).unwrap().pins;
    assert_eq!(reply["draft"]["units"], serde_json::to_value(layout_units(&pins).unwrap()).unwrap());

    let returned = Item::decode(&serde_json::to_vec(&reply["item"]).unwrap()).unwrap();
    let mut original = Item::new(Kind::Symbol).unwrap();
    original.id.clone_from(&returned.id);
    let mut editor = Editor::new(original.clone(), false).unwrap();
    let revision = editor.execute(editor.revision(), Action::GenerateFromPinTable { pins }).unwrap();
    let item = editor.snapshot();
    assert_eq!(returned.native().unwrap(), item.native().unwrap());
    let reopened = Item::decode(&returned.encode().unwrap()).unwrap();
    assert_eq!(reopened.native().unwrap(), item.native().unwrap());
    let symbol = reopened.symbol().unwrap();
    assert_eq!(symbol.units.len(), 2);
    assert_eq!(symbol.units[0].pins().iter().map(|pin| pin.number.as_str()).collect::<Vec<_>>(), ["A1", "A2", "A3", "A4"]);
    assert_eq!(symbol.units[1].pins().iter().map(|pin| pin.number.as_str()).collect::<Vec<_>>(), ["B1", "B2", "B3", "B4"]);

    editor.execute(revision, Action::Undo).unwrap();
    assert_eq!(editor.snapshot().native().unwrap(), original.native().unwrap());
    assert!(!editor.can_undo());
}

/// Across every layout tier (2.54 mm pitch, 1.27 mm pitch with 2.54 mm or 1.27 mm leads, and
/// lone 21-pin sides), 32-character pin names and adjacent pin numbers never overlap their
/// neighbours along the pitch axis, and top/bottom names sit inside the body.
#[test]
fn long_pin_names_never_overlap_their_neighbours_in_any_layout() {
    use crate::{library_graphics::Geometry, schematic::TextAlign};

    let long_name = "W".repeat(MAX_PIN_NAME_CHARS);
    let make_pins = |counts: [(PinSide, usize); 4]| -> Vec<PlannedPin> {
        let mut pins = Vec::new();
        let mut num = 1usize;
        for (side, count) in counts {
            for _ in 0..count {
                pins.push(PlannedPin {
                    number: format!("P{num}"),
                    name: Some(long_name.clone()),
                    electrical_type: ElectricalType::Input,
                    unit: "u1".into(),
                    side,
                });
                num += 1;
            }
        }
        pins
    };

    struct LayoutCase {
        label: &'static str,
        counts: [(PinSide, usize); 4],
        pitch: i64,
        lead: i64,
    }

    let cases = [
        LayoutCase {
            label: "roomy 2.54mm pitch",
            counts: [(PinSide::Left, 8), (PinSide::Right, 8), (PinSide::Top, 8), (PinSide::Bottom, 8)],
            pitch: 2 * GRID_NM,
            lead: 2 * GRID_NM,
        },
        LayoutCase {
            label: "dense 1.27mm pitch, 2.54mm leads",
            counts: [(PinSide::Left, 15), (PinSide::Right, 15), (PinSide::Top, 15), (PinSide::Bottom, 15)],
            pitch: GRID_NM,
            lead: 2 * GRID_NM,
        },
        LayoutCase {
            label: "densest 1.27mm pitch, 1.27mm leads",
            counts: [(PinSide::Left, 17), (PinSide::Right, 17), (PinSide::Top, 17), (PinSide::Bottom, 17)],
            pitch: GRID_NM,
            lead: GRID_NM,
        },
        LayoutCase {
            label: "lone 21-pin top/bottom sides",
            counts: [(PinSide::Left, 0), (PinSide::Right, 0), (PinSide::Top, 21), (PinSide::Bottom, 21)],
            pitch: GRID_NM,
            lead: 2 * GRID_NM,
        },
        LayoutCase {
            label: "lone 21-pin left/right sides",
            counts: [(PinSide::Left, 21), (PinSide::Right, 21), (PinSide::Top, 0), (PinSide::Bottom, 0)],
            pitch: GRID_NM,
            lead: 2 * GRID_NM,
        },
    ];

    for case in cases {
        let label = case.label;
        let units = layout_units(&make_pins(case.counts)).unwrap();
        let unit = &units[0];
        assert_eq!((unit.pin_pitch_nm, unit.lead_length_nm), (case.pitch, case.lead), "{label}");

        for side in [PinSide::Left, PinSide::Right, PinSide::Top, PinSide::Bottom] {
            let side_pins: Vec<&GeneratedPin> = unit.pins.iter().filter(|p| p.side == side).collect();
            let vertical_side = matches!(side, PinSide::Top | PinSide::Bottom);
            let mut name_spans: Vec<(i64, i64)> = Vec::new();
            let mut number_spans: Vec<(i64, i64)> = Vec::new();
            let mut lead_axes: Vec<i64> = Vec::new();

            for pin in &side_pins {
                pin.appearance.validate(pin.at, MAX_PIN_OFFSET_NM).unwrap();
                let graphics = pin.appearance.graphics(pin.at, &pin.number, pin.name.as_deref());
                let mut found_number = false;
                let mut found_name = false;
                for stroke in &graphics {
                    let Geometry::Text { at, text, height_nm, rotation, align } = &stroke.geometry else {
                        continue;
                    };
                    let half = height_nm / 2 + stroke.stroke_nm / 2;
                    if text == &long_name {
                        found_name = true;
                        if vertical_side {
                            assert_eq!(*rotation, 270, "{label} {side:?}: top/bottom names must rotate along the lead");
                            if side == PinSide::Top {
                                assert!(at.y_nm > unit.body_min.y_nm, "{label}: top name must sit inside the body");
                                assert_eq!(*align, TextAlign::End);
                            } else {
                                assert!(at.y_nm < unit.body_max.y_nm, "{label}: bottom name must sit inside the body");
                                assert_eq!(*align, TextAlign::Start);
                            }
                            name_spans.push((at.x_nm - half, at.x_nm + half));
                        } else {
                            assert_eq!(*rotation, 0, "{label} {side:?}: left/right names stay horizontal");
                            name_spans.push((at.y_nm - half, at.y_nm + half));
                        }
                    } else if text == &pin.number {
                        found_number = true;
                        if vertical_side {
                            assert_eq!(*rotation, 270, "{label} {side:?}: top/bottom numbers rotate along the lead");
                            number_spans.push((at.x_nm - half, at.x_nm + half));
                        } else {
                            number_spans.push((at.y_nm - half, at.y_nm + half));
                        }
                    }
                }
                assert!(found_name && found_number, "{label} {side:?}: expected both name and number labels");
                lead_axes.push(if vertical_side { pin.at.x_nm } else { pin.at.y_nm });
            }

            for pair in name_spans.windows(2) {
                assert!(pair[0].1 < pair[1].0, "{label} {side:?}: adjacent pin names overlap: {pair:?}");
            }
            for pair in number_spans.windows(2) {
                assert!(pair[0].1 < pair[1].0, "{label} {side:?}: adjacent pin numbers overlap: {pair:?}");
            }
            if vertical_side {
                for (index, &(lo, hi)) in number_spans.iter().enumerate() {
                    if let Some(&prev_lead) = index.checked_sub(1).and_then(|i| lead_axes.get(i)) {
                        assert!(prev_lead < lo, "{label} {side:?}: pin number {lo}..{hi} overlaps previous lead {prev_lead}");
                    }
                    if let Some(&next_lead) = lead_axes.get(index + 1) {
                        assert!(hi < next_lead, "{label} {side:?}: pin number {lo}..{hi} overlaps next lead {next_lead}");
                    }
                }
            }
        }
    }
}

/// Drawn extents of every pin name of a unit, stroke width included, as `(name, side, min, max)`,
/// taken from the same graphics the editors paint.
fn drawn_names(unit: &GeneratedUnit) -> Vec<(String, PinSide, Point, Point)> {
    use crate::library_graphics::Geometry;

    let mut names = Vec::new();
    for pin in &unit.pins {
        let Some(name) = &pin.name else { continue };
        let graphics = pin.appearance.graphics(pin.at, &pin.number, Some(name));
        let label = graphics.iter().rfind(|graphic| matches!(graphic.geometry, Geometry::Text { .. })).unwrap();
        assert!(matches!(&label.geometry, Geometry::Text { text, .. } if text == name));
        let ink: Vec<Point> = label.paths().into_iter().flatten().collect();
        let pen = label.stroke_nm / 2;
        let xs = || ink.iter().map(|p| p.x_nm);
        let ys = || ink.iter().map(|p| p.y_nm);
        names.push((
            name.clone(),
            pin.side,
            Point { x_nm: xs().min().unwrap() - pen, y_nm: ys().min().unwrap() - pen },
            Point { x_nm: xs().max().unwrap() + pen, y_nm: ys().max().unwrap() + pen },
        ));
    }
    names
}

/// Lay out one unit with these names on its left, right, top and bottom sides.
fn named_unit(names: [&[&str]; 4]) -> GeneratedUnit {
    let mut csv = String::from("Number,Name,Type,Side\n");
    let mut number = 0;
    for (side, names) in SIDES.iter().zip(names) {
        for name in names {
            number += 1;
            csv.push_str(&format!("{number},{name},input,{side}\n"));
        }
    }
    layout_units(&planned(&csv)).unwrap().remove(0)
}

/// Body width and height in grid steps.
fn body_size(unit: &GeneratedUnit) -> (i64, i64) {
    ((unit.body_max.x_nm - unit.body_min.x_nm) / GRID_NM, (unit.body_max.y_nm - unit.body_min.y_nm) / GRID_NM)
}

/// The body grows until names from different sides are clear of each other and inside it, and no
/// further: names that fit the smallest body keep it. Pins keep the pitch, leads and order their
/// counts give them and stay within the 12.7 mm limit.
#[test]
fn body_grows_until_pin_names_of_different_sides_are_clear() {
    let twelve = ["ADDRESS_BUS0"; 12];
    /// Label, names per side, pin pitch and expected body size in grid steps.
    type Case<'a> = (&'a str, [&'a [&'a str]; 4], i64, (i64, i64));
    let cases: [Case<'_>; 7] = [
        ("short names", [&["IN1", "IN2"], &["OUT1", "OUT2"], &["VDD"], &["GND"]], 2, (8, 8)),
        ("facing names", [&["CHIP_SELECT", "CLOCK_IN"], &["INTERRUPT_N", "DATA_READY"], &[], &[]], 2, (16, 8)),
        ("names in the corners", [&["IN1", "IN2"], &["OUT1", "OUT2", "OUT3"], &["VDD", "VDDIO"], &["GND"]], 2, (10, 8)),
        ("top against bottom", [&[], &[], &["SUPPLY_MAIN"], &["GROUND_MAIN"]], 2, (8, 16)),
        ("one side alone", [&["OSCILLATOR_INPUT"], &[], &[], &[]], 2, (12, 2)),
        ("narrow letters", [&["IIIIIIIIIIII"], &["IIIIIIIIIIII"], &[], &[]], 2, (8, 8)),
        ("dense sides", [&twelve, &twelve, &[], &[]], 1, (14, 14)),
    ];
    let mut sizes = Vec::new();
    for (label, names, pitch, expected) in cases {
        let unit = named_unit(names);
        assert_eq!((unit.pin_pitch_nm, unit.lead_length_nm), (pitch * GRID_NM, 2 * GRID_NM), "{label}");
        let numbers: Vec<_> = unit.pins.iter().map(|pin| pin.number.parse::<usize>().unwrap()).collect();
        assert_eq!(numbers, (1..=unit.pins.len()).collect::<Vec<_>>(), "{label}");
        for pin in &unit.pins {
            pin.appearance.validate(pin.at, MAX_PIN_OFFSET_NM).unwrap();
            assert!(pin.at.x_nm.abs() <= MAX_PIN_OFFSET_NM && pin.at.y_nm.abs() <= MAX_PIN_OFFSET_NM, "{label}");
            let end = pin.appearance.end(pin.at);
            let on_edge = match pin.side {
                PinSide::Left => end.x_nm == unit.body_min.x_nm,
                PinSide::Right => end.x_nm == unit.body_max.x_nm,
                PinSide::Top => end.y_nm == unit.body_min.y_nm,
                PinSide::Bottom => end.y_nm == unit.body_max.y_nm,
            };
            assert!(on_edge, "{label}: pin {} leaves its body edge", pin.number);
        }
        let drawn = drawn_names(&unit);
        for (index, (name, side, min, max)) in drawn.iter().enumerate() {
            assert!(min.x_nm > unit.body_min.x_nm && max.x_nm < unit.body_max.x_nm, "{label}: {name} leaves the body");
            assert!(min.y_nm > unit.body_min.y_nm && max.y_nm < unit.body_max.y_nm, "{label}: {name} leaves the body");
            for (other, other_side, other_min, other_max) in &drawn[index + 1..] {
                // The widest gap on either axis; stated here so a smaller clearance in the code fails.
                let gap = [other_min.x_nm - max.x_nm, min.x_nm - other_max.x_nm, other_min.y_nm - max.y_nm, min.y_nm - other_max.y_nm];
                assert!(side == other_side || gap.iter().any(|gap| *gap >= 400_000), "{label}: {name} is too close to {other}");
            }
        }
        sizes.push((label, body_size(&unit), expected));
    }
    assert!(sizes.iter().all(|(_, actual, expected)| actual == expected), "{sizes:?}");
}

/// Names too long for the largest body still generate a symbol inside the pin limit. The body
/// only grows when that separates some names or brings some inside.
#[test]
fn names_too_long_for_the_largest_body_still_generate() {
    let long = "W".repeat(MAX_PIN_NAME_CHARS);
    let hopeless = named_unit([&[&long], &[&long], &[], &[]]);
    assert_eq!(body_size(&hopeless), (8, 8));

    let mixed = named_unit([&[&long, "CHIP_SELECT"], &[&long, "INTERRUPT_N"], &[], &[]]);
    assert_eq!(body_size(&mixed), (16, 8));
    assert!(mixed.pins.iter().all(|pin| pin.at.x_nm.abs() <= MAX_PIN_OFFSET_NM));
}

/// A unit with pins on one side is only as large as its pins and names need, whichever side that
/// is; a second occupied side brings back the 10.16 mm minimum. The preview estimates follow the
/// same distinction. An overlong name keeps the 10.16 mm body it would stick out of anyway.
#[test]
fn pins_on_one_side_get_a_body_of_their_own_size() {
    let long = "W".repeat(MAX_PIN_NAME_CHARS);
    /// Label, names per side and expected body size in grid steps.
    type Case<'a> = (&'a str, [&'a [&'a str]; 4], (i64, i64));
    let cases: [Case<'_>; 9] = [
        ("one pin on the left", [&["GND"], &[], &[], &[]], (4, 2)),
        ("one pin on the right", [&[], &["GND"], &[], &[]], (4, 2)),
        ("one pin on top", [&[], &[], &["GND"], &[]], (2, 4)),
        ("one pin below", [&[], &[], &[], &["GND"]], (2, 4)),
        ("two pins", [&["1", "2"], &[], &[], &[]], (2, 4)),
        ("three pins", [&["1", "2", "3"], &[], &[], &[]], (2, 6)),
        ("eight pins", [&["1", "2", "3", "4", "5", "6", "7", "8"], &[], &[], &[]], (2, 16)),
        ("one pin on each of two sides", [&["1"], &["2"], &[], &[]], (8, 8)),
        ("overlong name", [&[&long], &[], &[], &[]], (8, 8)),
    ];
    let sizes: Vec<_> = cases.iter().map(|(label, names, expected)| (*label, body_size(&named_unit(*names)), *expected)).collect();
    assert!(sizes.iter().all(|(_, actual, expected)| actual == expected), "{sizes:?}");

    let mut pins = planned("Number,Name,Type,Side\n1,GND,passive,left\n");
    pins[0].name = None;
    assert_eq!(body_size(&layout_units(&pins).unwrap()[0]), (2, 2));

    assert_eq!(estimate_unit_body_nm(1, 0, 0, 0), (2 * GRID_NM, 4 * GRID_NM));
    assert_eq!(estimate_unit_body_nm(1, 1, 0, 0), (8 * GRID_NM, 8 * GRID_NM));
}

/// Pins without names take no room, so they leave the smallest body unchanged.
#[test]
fn unnamed_pins_keep_the_smallest_body() {
    let mut pins = planned(&table(1, [2, 2, 1, 1]));
    for pin in &mut pins {
        pin.name = None;
    }
    assert_eq!(body_size(&layout_units(&pins).unwrap()[0]), (8, 8));
}
