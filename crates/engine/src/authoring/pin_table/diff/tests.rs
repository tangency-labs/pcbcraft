use super::*;
use crate::{
    Session, SessionScope,
    authoring::{
        Action, Item, Kind, Primitive, Session as Editor,
        pin_table::{Delimiter, preview},
    },
    library::sources,
    schematic::{PinAppearance, Point},
};
use serde_json::json;

const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

/// Build a synthetic multi-unit CSV table with `units` units and `per_side[i]` pins per side.
fn synthetic_csv(units: usize, per_side: [usize; 4], renamed: &[(usize, &str)]) -> String {
    let mut csv = String::from("Number,Name,Type,Unit,Side\n");
    let mut number = 0usize;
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
                let name = renamed
                    .iter()
                    .find_map(|&(target, replacement)| (target == number).then_some(replacement.to_owned()))
                    .unwrap_or_else(|| format!("SIG_{number}/ALT"));
                csv.push_str(&format!("{number},{name},{etype},bank-{unit},{side}\n"));
            }
        }
    }
    csv
}

/// Generate an authoring symbol from a CSV table using the shared preview and authoring action.
fn generate_symbol(csv: &str) -> Item {
    let parsed = preview(csv, Delimiter::Comma, true, None);
    assert!(parsed.can_accept(), "{:?}", parsed.findings);
    let pins = parsed.into_import_plan(0).unwrap().pins;
    let mut editor = Editor::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::GenerateFromPinTable { pins }).unwrap();
    (*editor.snapshot()).clone()
}

#[test]
fn default_and_drawing_order_are_compared_independently_of_pin_changes() {
    let csv = synthetic_csv(3, [1, 0, 0, 0], &[]);
    let mut symbol = generate_symbol(&csv);
    let parsed = preview(&csv, Delimiter::Comma, true, None);
    assert!(parsed.diff_against(&symbol).unwrap().unwrap().is_empty());

    symbol.unit_order.swap(1, 2);
    let order_only = parsed.diff_against(&symbol).unwrap().unwrap();
    assert!(!order_only.is_empty());
    assert!(order_only.changes.is_empty());
    assert!(order_only.default_unit_change.is_none());
    let order = order_only.unit_order_change.unwrap();
    assert_eq!(order.before, ["bank-1", "bank-3", "bank-2"]);
    assert_eq!(order.after, ["bank-1", "bank-2", "bank-3"]);

    assert!(order_only.active_unit_change.is_none());
}

#[test]
fn selecting_a_drawing_does_not_change_the_placement_default() {
    let csv = "Number,Name,Type,Unit,Side\n1,VCC,power_in,power,top\n2,TX,output,io,right\n";
    let mut editor = Editor::new(generate_symbol(csv), false).unwrap();
    editor.execute(editor.revision(), Action::SelectUnit { unit: "io".into() }).unwrap();
    let symbol = editor.snapshot();
    assert_eq!(symbol.unit, "io");
    assert_eq!(symbol.symbol().unwrap().unit_id(), "power");

    let same = preview(csv, Delimiter::Comma, true, None).diff_against(&symbol).unwrap().unwrap();
    assert!(!same.is_empty());
    assert!(same.changes.is_empty());
    assert!(same.default_unit_change.is_none());
    assert!(same.unit_order_change.is_none());
    let active = same.active_unit_change.unwrap();
    assert_eq!(active.before, "io");
    assert_eq!(active.after, "power");

    let reversed = "Number,Name,Type,Unit,Side\n2,TX,output,io,right\n1,VCC,power_in,power,top\n";
    let diff = preview(reversed, Delimiter::Comma, true, None).diff_against(&symbol).unwrap().unwrap();
    assert!(diff.changes.is_empty());
    assert!(diff.active_unit_change.is_none());
    let default = diff.default_unit_change.unwrap();
    assert_eq!(default.before, "power");
    assert_eq!(default.after, generate_symbol(reversed).symbol().unwrap().unit_id());
    let order = diff.unit_order_change.unwrap();
    assert_eq!(order.before, ["power", "io"]);
    assert_eq!(order.after, ["io", "power"]);

    // With no explicit order, native export uses sorted keys even if power is active.
    let mut legacy = generate_symbol(csv);
    legacy.unit_order.clear();
    assert_eq!(legacy.symbol().unwrap().unit_id(), "io");
    let diff = preview(csv, Delimiter::Comma, true, None).diff_against(&legacy).unwrap().unwrap();
    assert!(diff.active_unit_change.is_none());
    assert_eq!(diff.default_unit_change.unwrap().before, "io");
}

#[test]
fn same_table_reports_lost_alternates_on_the_affected_terminal() {
    let csv = synthetic_csv(1, [2, 0, 0, 0], &[]);
    let symbol = generate_symbol(&csv);
    let alternate = AlternatePinFunction { name: "UART_TX".into(), electrical_type: ElectricalType::Output };
    let (id, mut primitive) = symbol
        .objects
        .iter()
        .find_map(|(&id, pin)| match pin {
            Primitive::Pin { number, .. } if number == "2" => Some((id, pin.clone())),
            _ => None,
        })
        .unwrap();
    if let Primitive::Pin { alternates, .. } = &mut primitive {
        alternates.push(alternate.clone());
    }
    // Use the editor so the draft format is promoted to support alternate functions.
    let mut editor = Editor::new(symbol, false).unwrap();
    editor.execute(editor.revision(), Action::Replace { object: id, primitive }).unwrap();
    let symbol = editor.snapshot();

    let mut session = Session::default();
    let reply = session.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": csv, "item": *symbol})).unwrap();
    let diff = &reply["diff"];
    assert_eq!(diff["modified_count"], 1);
    assert_eq!(diff["unchanged_count"], 1);
    assert_eq!(diff["has_terminal_number_changes"], false);
    let change = &diff["changes"][0];
    assert_eq!(change["number"], "2");
    assert_eq!(change["kind"], "modified");
    assert_eq!(change["changed_fields"], json!(["alternates"]));
    assert_eq!(change["before"]["alternates"], json!([alternate]));
    assert_eq!(change["after"]["alternates"], json!([]));
    assert_eq!(change["existing_objects"][0]["object"], id.to_string());
}

/// Done test: changing 3 pin names in the CSV previews exactly 3 changes against the generated
/// symbol through the shared `library.preview_pin_table` command, without mutating session state.
#[test]
fn changing_three_pin_names_previews_exactly_three_changes_against_generated_symbol() {
    let original_csv = synthetic_csv(4, [16, 16, 16, 16], &[]);
    let generated = generate_symbol(&original_csv);
    let item_value = serde_json::to_value(&generated).unwrap();

    let mut session = Session::default();
    let before = session.inspect();

    // Re-importing the unchanged CSV reports zero changes and 256 unchanged pins.
    let same = session.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": original_csv, "item": item_value})).unwrap();
    assert_eq!(session.inspect(), before);
    assert_eq!(same["created"], false);
    assert_eq!(same["saved"], false);
    assert_eq!(same["can_accept"], true);
    assert_eq!(same["can_generate"], true);
    assert_eq!(same["diff"]["existing_pin_count"], 256);
    assert_eq!(same["diff"]["incoming_pin_count"], 256);
    assert_eq!(same["diff"]["added_count"], 0);
    assert_eq!(same["diff"]["removed_count"], 0);
    assert_eq!(same["diff"]["modified_count"], 0);
    assert_eq!(same["diff"]["unchanged_count"], 256);
    assert_eq!(same["diff"]["has_terminal_number_changes"], false);
    assert_eq!(same["diff"]["changes"].as_array().unwrap().len(), 0);

    // Changing 3 pin names across different units previews exactly 3 modified pin changes.
    let renamed = [(1, "CLK_IN"), (75, "UART_TX/DBG"), (256, "VDD_CORE")];
    let updated_csv = synthetic_csv(4, [16, 16, 16, 16], &renamed);
    let reply = session.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": updated_csv, "item": item_value})).unwrap();
    assert_eq!(session.inspect(), before);
    assert_eq!(reply["created"], false);
    assert_eq!(reply["saved"], false);
    assert_eq!(reply["can_accept"], true);
    assert_eq!(reply["can_generate"], true);

    let diff = &reply["diff"];
    assert_eq!(diff["existing_pin_count"], 256);
    assert_eq!(diff["incoming_pin_count"], 256);
    assert_eq!(diff["added_count"], 0);
    assert_eq!(diff["removed_count"], 0);
    assert_eq!(diff["modified_count"], 3);
    assert_eq!(diff["unchanged_count"], 253);
    assert_eq!(diff["has_terminal_number_changes"], false);
    assert_eq!(diff["added_units"], json!([]));
    assert_eq!(diff["removed_units"], json!([]));

    let changes = diff["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    for (entry, &(pin_num, new_name)) in changes.iter().zip(&renamed) {
        assert_eq!(entry["number"], pin_num.to_string());
        assert_eq!(entry["kind"], "modified");
        assert_eq!(entry["changed_fields"], json!(["name"]));
        assert_eq!(entry["before"]["name"], format!("SIG_{pin_num}/ALT"));
        assert_eq!(entry["after"]["name"], new_name);
        let objects = entry["existing_objects"].as_array().unwrap();
        assert_eq!(objects.len(), 1);
        let obj_unit = objects[0]["unit"].as_str().unwrap();
        let obj_id: u64 = objects[0]["object"].as_str().unwrap().parse().unwrap();
        let unit_map = if obj_unit == generated.unit { &generated.objects } else { &generated.other_units[obj_unit] };
        let Primitive::Pin { number, .. } = &unit_map[&obj_id] else {
            panic!("existing_objects must reference a pin primitive");
        };
        assert_eq!(number, &pin_num.to_string());
    }
}

/// Diff reports added pins, removed pins, all modified fields (name, electrical type, unit, side),
/// added/removed units, and never guesses pin-number correspondence from display names.
#[test]
fn diff_reports_added_removed_and_all_modified_fields_and_units() {
    let initial_csv = "Number,Name,Type,Unit,Side\n\
                       1,VCC,power_in,power,top\n\
                       2,GND,power_in,power,bottom\n\
                       3,SDA,I/O,io,left\n\
                       4,SCL,input,io,right\n";
    let generated = generate_symbol(initial_csv);

    // Pin 1: unchanged.
    // Pin 2: removed (renumbered to 20 with same name "GND" — must appear as removed 2 + added 20).
    // Pin 3: name + electrical_type + side changed.
    // Pin 4: moved from unit "io" to unit "bus" (so unit "io" is removed and "bus" is added).
    let updated_csv = "Number,Name,Type,Unit,Side\n\
                       1,VCC,power_in,power,top\n\
                       3,SDA_NEW,output,bus,right\n\
                       4,SCL,input,bus,right\n\
                       20,GND,power_in,power,bottom\n";
    let parsed = preview(updated_csv, Delimiter::Comma, true, None);
    let diff = parsed.diff_against(&generated).unwrap().unwrap();

    assert_eq!(diff.existing_pin_count, 4);
    assert_eq!(diff.incoming_pin_count, 4);
    assert_eq!(diff.unchanged_count, 1);
    assert_eq!(diff.modified_count, 2);
    assert_eq!(diff.added_count, 1);
    assert_eq!(diff.removed_count, 1);
    assert!(diff.has_terminal_number_changes);
    assert_eq!(diff.added_units, vec!["bus"]);
    assert_eq!(diff.removed_units, vec!["io"]);
    assert_eq!(diff.changes.len(), 4);

    assert_eq!(diff.changes[0].number, "3");
    assert_eq!(diff.changes[0].kind, PinChangeKind::Modified);
    assert_eq!(
        diff.changes[0].changed_fields,
        vec![PinFieldChange::Name, PinFieldChange::ElectricalType, PinFieldChange::Unit, PinFieldChange::Side]
    );
    assert_eq!(diff.changes[0].existing_objects.len(), 1);

    assert_eq!(diff.changes[1].number, "4");
    assert_eq!(diff.changes[1].kind, PinChangeKind::Modified);
    assert_eq!(diff.changes[1].changed_fields, vec![PinFieldChange::Unit]);

    assert_eq!(diff.changes[2].number, "20");
    assert_eq!(diff.changes[2].kind, PinChangeKind::Added);
    assert!(diff.changes[2].before.is_none());
    assert!(diff.changes[2].existing_objects.is_empty());

    assert_eq!(diff.changes[3].number, "2");
    assert_eq!(diff.changes[3].kind, PinChangeKind::Removed);
    assert!(diff.changes[3].after.is_none());
    assert_eq!(diff.changes[3].existing_objects.len(), 1);
}

/// `library.preview_pin_table` with `item` works identically in read-only sessions, rejects
/// footprints and malformed envelopes, returns `diff: null` when the table has validation
/// findings, and still computes `diff` when a valid table exceeds per-side layout capacity.
#[test]
fn preview_pin_table_with_item_works_in_read_only_scope_and_rejects_invalid_items() {
    let initial_csv = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n";
    let generated = generate_symbol(initial_csv);
    let item_value = serde_json::to_value(&generated).unwrap();
    let updated_csv = "Number,Name,Type,Unit,Side\n1,VDD,power_in,main,top\n2,GND,power_in,main,bottom\n";

    let mut edit = Session::with_scope(SessionScope::Edit);
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    let request = json!({"text": updated_csv, "item": item_value});
    let edit_reply = edit.execute(sources::PREVIEW_PIN_TABLE, &request).unwrap();
    let read_reply = reader.execute(sources::PREVIEW_PIN_TABLE, &request).unwrap();
    assert_eq!(read_reply, edit_reply);
    assert_eq!(read_reply["diff"]["modified_count"], 1);
    assert_eq!(read_reply["diff"]["changes"][0]["number"], "1");

    // Without `item`, `diff` is null.
    let no_item = reader.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": updated_csv})).unwrap();
    assert_eq!(no_item["diff"], json!(null));

    // With validation findings, `diff` is null while findings are still reported.
    let bad_csv = "Number,Name,Type,Unit,Side\n1,VDD,power_in,main,top\n1,GND,power_in,main,bottom\n";
    let with_findings = reader.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": bad_csv, "item": item_value})).unwrap();
    assert_eq!(with_findings["can_accept"], false);
    assert_eq!(with_findings["diff"], json!(null));

    // A valid table that exceeds per-side layout capacity still computes its re-import diff.
    let mut dense = String::from("Number,Name,Type,Unit,Side\n");
    for i in 1..=18 {
        dense.push_str(&format!("{i},P{i},input,main,left\n"));
    }
    dense.push_str("19,TOP,input,main,top\n");
    let over_cap = reader.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": dense, "item": item_value})).unwrap();
    assert_eq!(over_cap["can_accept"], true);
    assert_eq!(over_cap["can_generate"], false);
    assert!(over_cap["generation_error"].as_str().unwrap().contains("18 pins on its left side"));
    assert_eq!(over_cap["diff"]["incoming_pin_count"], 19);
    assert_eq!(over_cap["diff"]["added_count"], 17);
    assert_eq!(over_cap["diff"]["modified_count"], 2);

    // Footprint document and malformed `item` values are refused with specific error messages.
    let footprint = serde_json::to_value(Item::new(Kind::Footprint).unwrap()).unwrap();
    let footprint_err = reader.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": updated_csv, "item": footprint})).unwrap_err();
    assert_eq!(footprint_err.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert!(footprint_err.to_string().contains("Pin-table re-import diff requires a symbol document."), "{footprint_err}");
    for invalid in [json!(null), json!("symbol"), json!([]), json!({"kind": "symbol", "extra": 1})] {
        let error = reader.execute(sources::PREVIEW_PIN_TABLE, &json!({"text": updated_csv, "item": invalid})).unwrap_err();
        assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams, "{invalid}: {error}");
        assert!(error.to_string().contains("`item` must contain a valid bounded native authoring item"), "{invalid}: {error}");
    }
}

/// Legacy pins without explicit appearance report `before.side == None` (so side is marked
/// changed), and shared multi-unit pins report all existing primitive references and mark `unit`
/// as changed when consolidated to a single table unit.
#[test]
fn diff_handles_legacy_appearance_and_shared_multi_unit_pins() {
    let mut item = Item::new(Kind::Symbol).unwrap();
    item.objects.clear();
    item.objects.insert(
        10,
        Primitive::Pin {
            number: "1".into(),
            name: Some("VCC".into()),
            electrical_type: ElectricalType::PowerIn,
            alternates: Vec::new(),
            internal_pull: None,
            pull_resistance_range: None,
            at: Point { x_nm: -2_540_000, y_nm: 0 },
            appearance: None,
        },
    );
    item.other_units.insert(
        "aux".into(),
        BTreeMap::from([(
            20,
            Primitive::Pin {
                number: "1".into(),
                name: Some("VCC".into()),
                electrical_type: ElectricalType::PowerIn,
                alternates: Vec::new(),
                internal_pull: None,
                pull_resistance_range: None,
                at: Point { x_nm: -2_540_000, y_nm: 0 },
                appearance: None,
            },
        )]),
    );
    item.unit_order = vec![item.unit.clone(), "aux".into()];

    let csv = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,left\n";
    let parsed = preview(csv, Delimiter::Comma, true, None);
    let diff = parsed.diff_against(&item).unwrap().unwrap();
    assert_eq!(diff.existing_pin_count, 1);
    assert_eq!(diff.modified_count, 1);
    assert_eq!(diff.changes.len(), 1);
    assert_eq!(diff.changes[0].changed_fields, vec![PinFieldChange::Unit, PinFieldChange::Side]);
    assert_eq!(diff.changes[0].before.as_ref().unwrap().side, None);
    assert_eq!(diff.changes[0].after.as_ref().unwrap().side, Some(PinSide::Left));
    assert_eq!(
        diff.changes[0].existing_objects,
        vec![ExistingPinRef { unit: "main".into(), object: "10".into() }, ExistingPinRef { unit: "aux".into(), object: "20".into() }]
    );
}

#[test]
fn shared_pin_side_is_compared_in_the_surviving_unit_in_either_order() {
    let mut item = Item::new(Kind::Symbol).unwrap();
    let pin = |side: PinSide| Primitive::Pin {
        number: "1".into(),
        name: Some("VCC".into()),
        electrical_type: ElectricalType::PowerIn,
        alternates: Vec::new(),
        internal_pull: None,
        pull_resistance_range: None,
        at: Point { x_nm: 0, y_nm: 0 },
        appearance: Some(PinAppearance { orientation: side.lead_orientation(), ..PinAppearance::default() }),
    };
    item.unit = "a".into();
    item.objects = BTreeMap::from([(10, pin(PinSide::Left))]);
    item.other_units.insert("b".into(), BTreeMap::from([(20, pin(PinSide::Right))]));
    let a = ExistingPinRef { unit: "a".into(), object: "10".into() };
    let b = ExistingPinRef { unit: "b".into(), object: "20".into() };
    for refs in [[a.clone(), b.clone()], [b, a]] {
        item.unit_order = refs.iter().map(|reference| reference.unit.clone()).collect();
        for (side, fields) in [("left", vec![PinFieldChange::Unit, PinFieldChange::Side]), ("right", vec![PinFieldChange::Unit])] {
            let csv = format!("Number,Name,Type,Unit,Side\n1,VCC,power_in,B,{side}\n");
            let diff = preview(&csv, Delimiter::Comma, true, None).diff_against(&item).unwrap().unwrap();
            assert_eq!(diff.modified_count, 1);
            assert_eq!(diff.removed_units, ["a"]);
            let change = &diff.changes[0];
            assert_eq!(change.changed_fields, fields);
            assert_eq!(change.existing_objects, refs);
            let before = change.before.as_ref().unwrap();
            assert_eq!(before.unit, "b");
            assert_eq!(before.side, Some(PinSide::Right));
        }
    }
}

/// A draft symbol with an extra zero-pin unit reports that unit in `removed_units` and marks
/// the diff non-empty even when every pin matches the table.
#[test]
fn diff_reports_removed_zero_pin_unit_as_non_empty() {
    let csv = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n";
    let parsed = preview(csv, Delimiter::Comma, true, None);
    let pins = parsed.into_import_plan(0).unwrap().pins;
    let mut editor = Editor::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let rev = editor.execute(editor.revision(), Action::GenerateFromPinTable { pins }).unwrap();
    editor.execute(rev, Action::AddUnit { unit: "aux".into() }).unwrap();

    let diff = parsed.diff_against(&editor.snapshot()).unwrap().unwrap();
    assert!(diff.changes.is_empty());
    assert_eq!(diff.unchanged_count, 2);
    assert!(diff.added_units.is_empty());
    assert_eq!(diff.removed_units, vec!["aux"]);
    assert!(!diff.is_empty());
}
