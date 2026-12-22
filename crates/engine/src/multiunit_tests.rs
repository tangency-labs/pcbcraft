//! Multi-unit regression cases use original native data, not another EDA implementation.
mod package_completion;

use super::*;
use crate::{
    authoring::{Action, Item},
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
};

const SYMBOL: &str = include_str!("../../../examples/native-parts/symbols/dual-amplifier.json");

/// Keep commands on the same validated GUI/MCP path while supplying the current revision.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Install original native data and place the first drawing of one part.
fn session() -> Session {
    session_with_symbol(SYMBOL)
}

/// Exercise supported small physical packages without expanding footprint assignment scope.
fn session_with_symbol(symbol: &str) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":"units", "documents":{
                "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
                "symbols/dual.json":symbol,
            }}),
        )
        .unwrap();
    let definition = session.libraries.symbol("units", "dual-amplifier", 1).unwrap();
    let footprint = include_str!("../../../examples/native-parts/footprints/illustrative-six-pad.json").replace("parts-demo", "units");
    session
        .execute(
            "library.load_source",
            &json!({"source":"packages","documents":{
                "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
                "footprints/six-pad.json":footprint,
            }}),
        )
        .unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library":"units","definition":"dual-amplifier","definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    session
}

/// Both unit property targets edit one shared designator lock, retaining compatibility
/// addresses, terminals and physical ownership through reopen and one-step Undo.
#[test]
fn designator_lock_is_shared_by_all_placed_units() {
    let mut session = session();
    let first = session.project().unwrap().symbols()[0].clone();
    let part = first.component_id();
    apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":25_400_000,"y_nm":0}));
    let symbols = session.project().unwrap().symbols();
    let targets = [symbols[0].id(), symbols[1].id()];
    let terminals: Vec<_> = symbols.iter().map(|symbol| symbol.terminals()).collect();
    let owner = session.project().unwrap().components().next().unwrap();
    let reference = owner.reference().to_owned();
    let value = owner.value().to_owned();
    let placements = session.inspect()["project"]["schematic"]["symbols"].clone();
    for (target, locked) in [(&targets[0], true), (&targets[1], false), (&targets[1], true), (&targets[0], false)] {
        let before = session.snapshot().unwrap();
        let before_documents = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        apply(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":target,"reference":reference,"value":value,"designator_locked":locked}));
        assert_eq!(session.revision(), revision + 1);
        let edited = session.snapshot().unwrap();
        assert_eq!(edited.components().count(), 1);
        assert_eq!(session.inspect()["project"]["components"][0]["id"], part);
        assert_eq!(session.inspect()["project"]["components"][0]["designator_locked"], locked);
        assert_eq!(session.inspect()["project"]["schematic"]["symbols"], placements);
        assert_eq!(edited.units, before.units);
        assert_eq!(edited.footprint_assignments(), before.footprint_assignments());
        assert_eq!(edited.components().next().unwrap().part, before.components().next().unwrap().part);
        let saved = encode_documents(edited.clone()).unwrap();
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
        for project in [&edited, &reopened] {
            for (index, symbol) in project.symbols().iter().enumerate() {
                assert_eq!(symbol.id(), targets[index]);
                assert_eq!(symbol.component_id(), part);
                assert_eq!(symbol.terminals(), terminals[index]);
                assert_eq!(project.component(symbol).unwrap().designator_locked(), locked);
            }
        }
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_documents);
        session.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    }
}

/// Copying one locked unit creates one independent destination owner, not a link to the source.
#[test]
fn designator_lock_partial_unit_clipboard_has_independent_destination_owner() {
    let mut source = session();
    let first = source.project().unwrap().symbols()[0].clone();
    let owner = first.component_id();
    apply(&mut source, PLACE_UNIT, json!({"component":owner,"unit":"b","x_nm":25_400_000,"y_nm":0}));
    let second = source.project().unwrap().symbols()[1].id();
    let part = source.project().unwrap().components().next().unwrap();
    let fields = json!({"symbol":second,"reference":part.reference(),"value":part.value(),"designator_locked":true});
    apply(&mut source, SET_SYMBOL_FIELDS, fields);
    let before = encode_documents(source.snapshot().unwrap()).unwrap();
    let response = source.execute(clipboard::COPY, &json!({"items":{"symbols":[second],"wires":[]},"expected_revision":source.revision()})).unwrap();
    let text = response["clipboard"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap()["format"], "pcbcraft-clipboard/3");
    apply(&mut source, clipboard::PASTE, json!({"text":text,"x_nm":76_200_000,"y_nm":0}));
    let project = source.snapshot().unwrap();
    assert_eq!(project.components().count(), 2);
    assert_eq!(project.symbols().len(), 3);
    let duplicate = &project.symbols()[2];
    assert_ne!(duplicate.component_id(), owner);
    assert_eq!(duplicate.unit, "b");
    assert_eq!(project.symbols().iter().filter(|symbol| symbol.component_id() == duplicate.component_id()).count(), 1);
    assert_eq!(project.symbols().iter().filter(|symbol| symbol.component_id() == owner).count(), 2);
    assert!(project.component(duplicate).unwrap().designator_locked());
    let saved = encode_documents(project).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    source.apply("edit.undo", &Value::Null).unwrap();
    // Paste keeps issued numeric identities reserved; compare authored owners and units directly.
    assert_eq!(source.project().unwrap().components().count(), 1);
    assert_eq!(source.project().unwrap().symbols().len(), 2);
    assert!(source.project().unwrap().components().next().unwrap().designator_locked());
    assert_eq!(decode_documents(&before).unwrap().symbols().len(), 2);
}

/// Schemas cannot enforce terminal coverage, per-unit uniqueness or stable unit identities alone.
#[test]
fn codec_checks_units_and_logical_terminal_coverage() {
    let source: Value = serde_json::from_str(SYMBOL).unwrap();
    let definition = library::parse_symbol(SYMBOL).unwrap();
    assert_eq!(definition.pins().len(), 6);
    assert_eq!(definition.units.len(), 2);
    assert_eq!(definition.unit("b").unwrap().pins().len(), 4);
    let saved = serde_json::to_value(library::saved_copy(&definition)).unwrap();
    let mut with_library = saved.clone();
    with_library["library"] = json!("units");
    assert_eq!(library::read_saved_copy(with_library).unwrap().units, definition.units);
    for change in ["old_format", "duplicate_unit", "missing_terminal", "foreign_terminal", "duplicate_pin", "overlap", "empty_units"] {
        let mut value = source.clone();
        match change {
            "old_format" => value["format"] = json!(library::SYMBOL_FORMAT_V2),
            "duplicate_unit" => value["units"][1]["id"] = value["units"][0]["id"].clone(),
            "missing_terminal" => {
                value["units"][1]["pins"].as_array_mut().unwrap().retain(|p| p["terminal"] != "6");
            }
            "foreign_terminal" => value["units"][1]["pins"][0]["terminal"] = json!("99"),
            "duplicate_pin" => {
                let pin = value["units"][1]["pins"][0].clone();
                value["units"][1]["pins"].as_array_mut().unwrap().push(pin);
            }
            "overlap" => value["units"][1]["pins"][0]["at_nm"] = value["units"][1]["pins"][1]["at_nm"].clone(),
            _ => value["units"] = json!([]),
        }
        assert!(library::parse_symbol(&value.to_string()).is_err(), "accepted {change}");
    }
}

/// Mirroring one drawing keeps the shared component and the other placed unit untouched.
#[test]
fn mirrored_units_keep_the_shared_part_and_reopen_with_their_own_pose() {
    let mut session = session();
    let initial = session.snapshot().unwrap();
    let part = initial.symbols()[0].component_id();
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let target = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, PLACE_UNIT, json!({"sheet":target.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));
    let first_pins = initial.symbols()[0].pins();
    let unit_b = session.project().unwrap().for_sheet(target).unwrap().symbols()[0].id();

    apply(&mut session, MIRROR_SYMBOL, json!({"sheet":target.id(),"symbol":unit_b,"axis":"vertical"}));
    let mirrored = session.snapshot().unwrap();
    assert_eq!(mirrored.components().count(), 1);
    let projected = mirrored.for_sheet(target).unwrap();
    let placement = &projected.symbols()[0];
    assert_eq!(placement.id(), unit_b);
    assert_eq!(placement.component_id(), part);
    assert_eq!(placement.unit_id(), "b");
    assert!(placement.is_mirrored());
    assert_eq!(placement.turns(), 2);
    assert_eq!(placement.pins(), placement.unit_definition().pin_positions(placement.position, 2, true));
    assert_eq!(mirrored.symbols()[0].pins(), first_pins, "the other unit keeps its original pose");
    assert!(!mirrored.symbols()[0].is_mirrored());

    let documents = encode_documents(mirrored.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), documents);
    let reopened = reopened.for_sheet(target).unwrap();
    assert!(reopened.symbols()[0].is_mirrored());
    assert_eq!(reopened.symbols()[0].turns(), 2);
    assert_eq!(reopened.symbols()[0].pins(), placement.pins());

    session.apply("edit.undo", &Value::Null).unwrap();
    let restored = session.snapshot().unwrap();
    let restored_sheet = restored.for_sheet(target).unwrap();
    let restored_b = &restored_sheet.symbols()[0];
    assert!(!restored_b.is_mirrored());
    assert!(!restored.symbols()[0].is_mirrored());
}

/// Adding a unit consumes one drawing identity, no new part/reference, even without the library.
#[test]
fn pinned_units_share_fields_and_round_trip_across_sheets() {
    let mut session = session();
    let initial = session.snapshot().unwrap();
    let part = initial.symbols()[0].component_id();
    session.execute("library.remove_source", &json!({"source":"units"})).unwrap();
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let target = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, PLACE_UNIT, json!({"sheet":target.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));
    let project = session.snapshot().unwrap();
    assert_eq!(project.components().count(), 1);
    assert_eq!(project.all_symbols().count(), 2);
    let second = project.for_sheet(target).unwrap();
    let unit_b = &second.symbols()[0];
    assert_eq!(unit_b.component_id(), part);
    assert_eq!(unit_b.display_reference("U1"), "U1 B");
    assert!(unit_b.terminals().iter().any(|pin| pin.number() == "6"));
    assert!(!unit_b.terminals().iter().any(|pin| pin.number() == "1"));
    assert_eq!(second.terminal_position(unit_b.terminals()[0]), Some(Point { x_nm: 0, y_nm: -5_080_000 }));
    apply(&mut session, SET_SYMBOL_FIELDS, json!({"sheet":target.id(),"symbol":unit_b.id(),"reference":"U7","value":"Shared value"}));
    assert!(session.project().unwrap().components().all(|part| part.reference() == "U7" && part.value() == "Shared value"));
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), documents);
    assert_eq!(encode_documents(decode_packed(&encode_packed(project.clone()).unwrap()).unwrap().project).unwrap(), documents);
    let before = session.snapshot().unwrap();
    for unit in ["b", "missing"] {
        let revision = session.revision();
        assert!(
            session
                .apply(PLACE_UNIT, &json!({"sheet":target.id(),"component":part,"unit":unit,"x_nm":0,"y_nm":0,"expected_revision":revision}))
                .is_err()
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    apply(&mut session, DELETE_SYMBOL, json!({"sheet":initial.sheet_target().id(),"symbol":initial.symbols()[0].id()}));
    assert_eq!(session.project().unwrap().components().count(), 1);
    assert!(session.project().unwrap().available_units(&part).iter().any(|unit| unit.unit_id() == "a"));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().all_symbols().count(), 2);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().all_symbols().count(), 1);
    apply(&mut session, sheets::DELETE_SHEET, json!({"sheet":target.id()}));
    assert_eq!(session.project().unwrap().components().count(), 0);
}

/// Two placed units draw one marked shared pin. A bus entry whose wire end already sits on the
/// first drawing moves with it when both units move onto the other drawing's place, and is
/// refused when only its unit moves there, since the second drawing stays where the entry lands.
#[test]
fn an_entry_on_a_shared_marked_pin_tells_its_drawings_apart() {
    let mut session = session();
    let part = session.project().unwrap().symbols()[0].component_id();
    apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":25_400_000,"y_nm":0}));
    let project = session.snapshot().unwrap();
    let pin3 = |index: usize| {
        let symbol = &project.symbols()[index];
        let (terminal, at) = symbol.terminals().into_iter().zip(symbol.pins()).find(|(pin, _)| pin.number() == "3").unwrap();
        (symbol.id(), terminal, at)
    };
    let ((first, terminal, a), (second, _, b)) = (pin3(0), pin3(1));
    apply(&mut session, crate::buses::PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_left"}));
    let entry = session.project().unwrap().bus_entries()[0].clone();
    let end = entry.wire_end();
    let lone = |id: &str| json!({"symbols":[],"wires":[],"bus_entries":[id]});
    apply(&mut session, MOVE_ITEMS, json!({"items":lone(&entry.object_id()),"dx_nm":a.x_nm - end.x_nm,"dy_nm":a.y_nm - end.y_nm}));
    let target = session.project().unwrap().no_connect_target(terminal).unwrap();
    apply(&mut session, crate::no_connect::SET, json!({"target":target,"marked":true}));
    let marks: Vec<crate::schematic::Point> = session.project().unwrap().no_connect_appearances().map(|(_, at)| at).collect();
    assert!(marks.contains(&a) && marks.contains(&b), "{marks:?}");
    let delta = json!({"dx_nm":b.x_nm - a.x_nm,"dy_nm":b.y_nm - a.y_nm});

    let both = json!({"symbols":[first, second],"wires":[],"bus_entries":[entry.object_id()]});
    apply(&mut session, MOVE_ITEMS, json!({"items":both,"dx_nm":delta["dx_nm"],"dy_nm":delta["dy_nm"]}));
    assert_eq!(session.project().unwrap().bus_entries()[0].wire_end(), b);
    session.apply("edit.undo", &Value::Null).unwrap();

    let alone = json!({"symbols":[first],"wires":[],"bus_entries":[entry.object_id()]});
    let refused =
        session.execute(MOVE_ITEMS, &json!({"items":alone,"dx_nm":delta["dx_nm"],"dy_nm":delta["dy_nm"],"expected_revision":session.revision()}));
    assert!(refused.is_err_and(|error| error.to_string().contains(crate::no_connect::WIRE_BLOCKED)));
}

/// A group Mirror of both units and the entry carries the existing overlap too.
#[test]
fn mirroring_units_with_an_entry_on_their_shared_marked_pin_keeps_the_overlap() {
    let mut session = session();
    let part = session.project().unwrap().symbols()[0].component_id();
    apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":25_400_000,"y_nm":0}));
    let project = session.snapshot().unwrap();
    let symbol = &project.symbols()[0];
    let (terminal, a) = symbol.terminals().into_iter().zip(symbol.pins()).find(|(pin, _)| pin.number() == "3").unwrap();
    let ids: Vec<String> = project.symbols().iter().map(|symbol| symbol.id()).collect();
    apply(&mut session, crate::buses::PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_left"}));
    let entry = session.project().unwrap().bus_entries()[0].clone();
    let end = entry.wire_end();
    let lone = json!({"symbols":[],"wires":[],"bus_entries":[entry.object_id()]});
    apply(&mut session, MOVE_ITEMS, json!({"items":lone,"dx_nm":a.x_nm - end.x_nm,"dy_nm":a.y_nm - end.y_nm}));
    let target = session.project().unwrap().no_connect_target(terminal).unwrap();
    apply(&mut session, crate::no_connect::SET, json!({"target":target,"marked":true}));
    apply(&mut session, MIRROR_ITEMS, json!({"items":{"symbols":ids,"wires":[],"bus_entries":[entry.object_id()]},"axis":"horizontal"}));
    let project = session.project().unwrap();
    let landed = project.bus_entries()[0].wire_end();
    assert!(project.no_connect_appearances().any(|(_, at)| at == landed), "the mark stays under the entry");
}

/// Two units drawn so one unit's pin overlaps the other's marked pin. An entry already on that
/// point moves with the unit that draws the mark without being refused, whichever unit's pin a
/// coordinate search would find first there.
#[test]
fn an_entry_moves_with_the_unit_whose_marked_pin_it_sits_on() {
    let mut session = session();
    let part = session.project().unwrap().symbols()[0].component_id();
    apply(&mut session, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":10_160_000,"y_nm":0,"connect_pins":false}));
    let project = session.snapshot().unwrap();
    let (first, second) = (&project.symbols()[0], &project.symbols()[1]);
    let shared = first.pins().into_iter().find(|point| second.pins().contains(point));
    let Some(at) = shared else { panic!("the units' pins overlap: {:?} {:?}", first.pins(), second.pins()) };
    let (terminal, _) = second.terminals().into_iter().zip(second.pins()).find(|(_, point)| *point == at).unwrap();
    let second_id = second.id();
    apply(&mut session, crate::buses::PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_left"}));
    let entry = session.project().unwrap().bus_entries()[0].clone();
    let end = entry.wire_end();
    let lone = json!({"symbols":[],"wires":[],"bus_entries":[entry.object_id()]});
    apply(&mut session, MOVE_ITEMS, json!({"items":lone,"dx_nm":at.x_nm - end.x_nm,"dy_nm":at.y_nm - end.y_nm}));
    let target = session.project().unwrap().no_connect_target(terminal).unwrap();
    apply(&mut session, crate::no_connect::SET, json!({"target":target,"marked":true}));
    let items = json!({"symbols":[second_id],"wires":[],"bus_entries":[entry.object_id()]});
    apply(&mut session, MOVE_ITEMS, json!({"items":items,"dx_nm":0,"dy_nm":10_160_000}));
    assert_eq!(session.project().unwrap().bus_entries()[0].wire_end(), crate::schematic::Point { x_nm: at.x_nm, y_nm: at.y_nm + 10_160_000 });
}

/// Repeated bare supply appearances remain unconnected, without creating false physical nets.
#[test]
fn bare_shared_terminal_appearances_remain_unconnected() {
    let mut session = session();
    let first = session.snapshot().unwrap();
    let part = first.symbols()[0].component_id();
    let a = first.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let target = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, PLACE_UNIT, json!({"sheet":target.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));
    let project = session.snapshot().unwrap();
    let second = project.for_sheet(target).unwrap();
    let b = second.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
    assert_ne!(a, b);
    assert!(project.electrical_connectivity().net_for(a).is_none());
    assert!(project.electrical_connectivity().unconnected.contains(&a));
    assert!(project.electrical_connectivity().unconnected.contains(&b));
    // Board intent collapses shared appearances back to a single logical terminal.
    let baseline = board::update::Baseline::proposed(&project, &Default::default(), board::update::capture_source(&project).unwrap()).unwrap();
    assert_eq!(baseline.components.len(), 1);
    assert_eq!(baseline.components.values().next().unwrap().terminals.len(), 6);
    assert!(baseline.nets.is_empty());
}

/// Editing another unit preserves every parked drawing and updates shared terminal metadata.
#[test]
fn authoring_preserves_all_units_and_stable_primitive_ids() {
    let definition = library::parse_symbol(SYMBOL).unwrap();
    let mut item = Item::from_symbol(&definition).unwrap();
    item.license = "MIT OR Apache-2.0".into();
    let mut editor = authoring::Session::new(item, false).unwrap();
    let a_objects = editor.snapshot().objects.clone();
    editor.execute(editor.revision(), Action::SelectUnit { unit: "b".into() }).unwrap();
    let mut pin = editor
        .snapshot()
        .objects
        .iter()
        .find(|(_, pin)| matches!(pin, authoring::Primitive::Pin {number,..} if number == "3"))
        .map(|(id, p)| (*id, p.clone()))
        .unwrap();
    if let authoring::Primitive::Pin { name, .. } = &mut pin.1 {
        *name = Some("Supply".into());
    }
    editor.execute(editor.revision(), Action::Replace { object: pin.0, primitive: pin.1 }).unwrap();
    let encoded = editor.snapshot().encode().unwrap();
    let reopened = Item::decode(&encoded).unwrap();
    assert_eq!(reopened.other_units["a"].keys().collect::<Vec<_>>(), a_objects.keys().collect::<Vec<_>>());
    let native = reopened.symbol().unwrap();
    assert_eq!(native.units.len(), 2);
    assert!(native.units.iter().all(|unit| unit.pins().iter().find(|pin| pin.number == "3").unwrap().name.as_deref() == Some("Supply")));
    editor.execute(editor.revision(), Action::Undo).unwrap();
    editor.execute(editor.revision(), Action::Undo).unwrap();
    assert_eq!(editor.snapshot().unit, "a");
}

/// Both drawings resolve to the same physical package and shared pad, with one board baseline item.
#[test]
fn package_assignment_and_board_intent_use_complete_part_terminals() {
    let mut symbol: Value = serde_json::from_str(SYMBOL).unwrap();
    symbol["terminals"].as_array_mut().unwrap().retain(|terminal| matches!(terminal["id"].as_str(), Some("1" | "2" | "3")));
    symbol["units"][0]["pins"].as_array_mut().unwrap().retain(|pin| matches!(pin["terminal"].as_str(), Some("1" | "3")));
    symbol["units"][1]["pins"].as_array_mut().unwrap().retain(|pin| matches!(pin["terminal"].as_str(), Some("5" | "3")));
    symbol["units"][1]["pins"][0]["terminal"] = json!("2");
    let mut session = session_with_symbol(&symbol.to_string());
    let first = session.snapshot().unwrap();
    let part = first.symbols()[0].component_id();
    let symbol_a = first.symbols()[0].id();
    apply(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":"basic-components","definition":"sot23","definition_revision":4,
        "mapping":{"1":"1","2":"2","3":"3"}}),
    );
    apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":0,"y_nm":0}));
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let target = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, PLACE_UNIT, json!({"sheet":target.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));
    let second = session.project().unwrap().for_sheet(target).unwrap();
    let symbol_b = second.symbols()[0].id();
    for (sheet, symbol, terminal, bend) in [(first.sheet_target(), symbol_a, "1", 5_080_000), (target, symbol_b, "2", -5_080_000)] {
        apply(
            &mut session,
            DRAW_WIRE,
            json!({"sheet":sheet.id(),"from":{"symbol":symbol,"terminal":terminal},"to":{"symbol":symbol,"terminal":"3"},
            "bends":[{"x_nm":bend,"y_nm":-5_080_000}],"auto_heal":false}),
        );
    }
    let project = session.snapshot().unwrap();
    let a = first.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
    let b = second.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
    assert_eq!(project.pad_for_terminal(a), project.pad_for_terminal(b));
    assert!(project.pad_for_terminal(a).is_some());
    apply(&mut session, board::update::INITIALIZE_BASELINE, json!({}));
    let project = session.snapshot().unwrap();
    let baseline = project.board.baseline.as_ref().unwrap();
    assert_eq!(baseline.components.len(), 1);
    assert_eq!(baseline.nets.len(), 1);
    assert_eq!(baseline.nets[0].terminals.len(), 3);
    assert_eq!(project.board.footprints().len(), 1);
    apply(&mut session, DELETE_SYMBOL, json!({"sheet":first.sheet_target().id(),"symbol":first.symbols()[0].id()}));
    assert_eq!(session.project().unwrap().board.footprints().len(), 1);
    assert_eq!(session.project().unwrap().components().count(), 1);
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
}

/// One hierarchy duplication must share its part remap across root and child unit drawings.
#[test]
fn clipboard_preserves_unit_groups_across_sheets() {
    let mut session = session();
    let first = session.snapshot().unwrap();
    let root = first.sheet_target();
    let part = first.symbols()[0].component_id();
    apply(&mut session, hierarchy::CREATE_CHILD, json!({"name":"Child","x_nm":30_480_000,"y_nm":0}));
    let project = session.snapshot().unwrap();
    let child = project.sheets().nth(1).unwrap().target;
    let block = format!("sheet-symbol-{}", project.subsheets[0].id);
    apply(&mut session, PLACE_UNIT, json!({"sheet":child.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));
    let project = session.snapshot().unwrap();
    let items = selection::Selection::one_symbol(first.symbols()[0].id());
    let fragment = clipboard::Fragment::capture_with_hierarchy(&project, &items, &std::collections::BTreeSet::from([block]), false).unwrap();
    let (copied, _) =
        fragment.placed(&project, Point { x_nm: 76_200_000, y_nm: 0 }, project.allocation_high_water() + 1, &Default::default()).unwrap();
    assert_eq!(copied.components().count(), 2);
    assert_eq!(copied.all_symbols().count(), 4);
    for part in copied.components() {
        assert_eq!(copied.all_symbols().filter(|symbol| symbol.component_id() == part.id()).count(), 2);
    }
    let docs = encode_documents(Arc::new(copied)).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    // Cutting one drawing preserves the part represented by the child's other drawing.
    apply(&mut session, clipboard::CUT, json!({"sheet":root.id(),"items":items}));
    assert_eq!(session.project().unwrap().components().count(), 1);
}

/// Authoring rejects ambiguous unit maps and keeps exported geometry independent of selection.
#[test]
fn authoring_unit_selection_and_rejected_payloads_preserve_data() {
    let definition = library::parse_symbol(SYMBOL).unwrap();
    let item = Item::from_symbol(&definition).unwrap();
    let mut session = authoring::Session::new(item, false).unwrap();
    let original = session.snapshot().native().unwrap();
    session.execute(session.revision(), Action::SelectUnit { unit: "b".into() }).unwrap();
    let mut switched = session.snapshot().native().unwrap();
    switched["revision"] = original["revision"].clone();
    assert_eq!(switched, original);
    let json = serde_json::to_value(session.snapshot().as_ref()).unwrap();
    let mut aliased = json.clone();
    let object = aliased["other_units"]["a"].as_object_mut().unwrap();
    let first = object.keys().next().unwrap().clone();
    let value = object.remove(&first).unwrap();
    object.insert(format!("0{first}"), value);
    assert!(Item::decode(aliased.to_string().as_bytes()).is_err());
    let mut colliding = json.clone();
    colliding["other_units"]["a"] = colliding["objects"].clone();
    assert!(Item::decode(colliding.to_string().as_bytes()).is_err());
    let repeated = format!("{{\"a\":{},\"a\":{}}}", json["other_units"]["a"], json["other_units"]["a"]);
    let mut encoded = json.clone();
    encoded["other_units"] = json!({});
    let encoded = encoded.to_string().replace("\"other_units\":{}", &format!("\"other_units\":{repeated}"));
    assert!(Item::decode(encoded.as_bytes()).is_err());
    let before = session.snapshot();
    assert!(session.execute(session.revision(), Action::AddUnit { unit: "a".into() }).is_err());
    assert_eq!(session.snapshot(), before);
}

/// Source array order determines initial placement even when another unit is selected for editing.
#[test]
fn authoring_preserves_non_alphabetic_default_unit_order() {
    let mut source: Value = serde_json::from_str(SYMBOL).unwrap();
    source["units"][0]["id"] = json!("z");
    source["units"][1]["id"] = json!("a");
    let definition = library::parse_symbol(&source.to_string()).unwrap();
    let mut item = Item::from_symbol(&definition).unwrap();
    item.license = "MIT OR Apache-2.0".into();
    let mut editor = authoring::Session::new(item, false).unwrap();
    for unit in ["a", "z", "a"] {
        editor.execute(editor.revision(), Action::SelectUnit { unit: unit.into() }).unwrap();
        let reopened = Item::decode(&editor.snapshot().encode().unwrap()).unwrap();
        let native = library::parse_symbol(&reopened.export_native().unwrap().to_string()).unwrap();
        assert_eq!(native.format(), library::SYMBOL_FORMAT_V5);
        assert_eq!(native.units, definition.units);
        assert_eq!(native.units[0].unit_id(), "z");
        assert_eq!(native.units[1].unit_id(), "a");
    }
}

/// A unit suffix cannot alias a valid base designator on an independent part.
#[test]
fn displayed_unit_reference_cannot_alias_another_base_reference() {
    let session = session();
    let symbol = &session.project().unwrap().symbols()[0];
    assert_eq!(symbol.display_reference("U1"), "U1 A");
    assert_ne!(symbol.display_reference("U1"), "U1A");
}

/// Relocating a cut unit with a hierarchy block reuses the part retained by a remote unit.
#[test]
fn hierarchy_relocation_keeps_current_package_of_a_retained_root_part() {
    let mut session = session();
    let first = session.snapshot().unwrap();
    let root = first.sheet_target();
    let part = first.symbols()[0].component_id();
    apply(&mut session, hierarchy::CREATE_CHILD, json!({"name":"Empty child","x_nm":30_480_000,"y_nm":0}));
    let block = format!("sheet-symbol-{}", session.project().unwrap().subsheets[0].id);
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Remote"}));
    let remote = session.project().unwrap().sheets().find(|sheet| sheet.name == "Remote").unwrap().target;
    apply(&mut session, PLACE_UNIT, json!({"sheet":remote.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));
    let package = session.libraries.footprint("units", "illustrative-six-pad", 1).unwrap();
    apply(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":package.library,"definition":package.id,
        "definition_revision":package.revision,"mapping":{"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"}}),
    );
    let text = session
        .execute(
            clipboard::CUT,
            &json!({"sheet":root.id(),"items":selection::Selection::one_symbol(first.symbols()[0].id()),
        "objects":[block],"expected_revision":session.revision()}),
        )
        .unwrap()["clipboard"]
        .as_str()
        .unwrap()
        .to_owned();
    apply(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":package.library,"definition":package.id,
        "definition_revision":package.revision,"mapping":{"1":"2","2":"1","3":"3","4":"4","5":"5","6":"6"}}),
    );
    let changed = session.snapshot().unwrap();
    apply(&mut session, clipboard::PASTE, json!({"sheet":root.id(),"text":text,"reuse_sheets":true,"x_nm":76_200_000,"y_nm":0}));
    let project = session.snapshot().unwrap();
    assert_eq!(project.components().count(), 1);
    assert_eq!(project.all_symbols().count(), 2);
    assert_eq!(project.footprint_assignments()[0]["mapping"]["1"], "2");
    let docs = encode_documents(project).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&changed, &session.snapshot().unwrap());
}

/// A unit placed as if (0, 0) were the paper corner can land off the sheet (#1497). The unit is
/// kept and its reply names the paper's corners, as for `schematic.place_symbol`.
#[test]
fn placing_a_unit_off_the_paper_is_kept_and_reported() {
    let mut session = session();
    let part = session.project().unwrap().symbols()[0].component_id();
    let params = json!({"component":part,"unit":"b","x_nm":300_000_000,"y_nm":200_000_000,"expected_revision":session.revision()});
    let reply = session.execute(PLACE_UNIT, &params).unwrap();
    let [top_left, bottom_right] = session.project().unwrap().page().unwrap().corners();
    assert_eq!(reply["off_sheet"]["x_nm"], 300_000_000, "{reply}");
    assert_eq!(reply["off_sheet"]["paper"]["top_left_nm"], json!([top_left.x_nm, top_left.y_nm]));
    assert_eq!(reply["off_sheet"]["paper"]["bottom_right_nm"], json!([bottom_right.x_nm, bottom_right.y_nm]));
    assert_eq!(session.project().unwrap().symbols().len(), 2, "the off-sheet unit is kept");
}
