//! Placed-symbol reflections compose with quarter turns without changing identities or wiring.
use super::*;
use crate::{
    clipboard::{Fragment, PasteOptions},
    persistence::{decode, decode_documents, decode_packed, encode, encode_documents, encode_packed},
    schematic::{GRID_NM, MirrorAxis, Point},
    selection::Selection,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Keep commands on the same validated GUI/MCP path while supplying the current revision.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Place the starter two-pin resistor at the origin and return its stable placement ID.
fn resistor(session: &mut Session) -> String {
    apply(session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    session.project().unwrap().symbols()[0].id()
}

/// Both axes compose with every quarter turn, publish the expected pins, and restore the exact
/// authored placement when applied twice. Identities, fields, undo and redo stay authoritative.
#[test]
fn both_axes_compose_with_every_turn_and_restore_on_repeat() {
    // The starter resistor's pins sit at -4 and +4 grid steps on the local X axis.
    let pin = |x: i64, y: i64| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM };
    for turn in 0..4 {
        for axis in [MirrorAxis::Horizontal, MirrorAxis::Vertical] {
            let mut session = Session::default();
            session.apply("project.new", &json!({"name": "Mirror"})).unwrap();
            let symbol = resistor(&mut session);
            apply(
                &mut session,
                SET_SYMBOL_FIELDS,
                json!({"symbol":symbol,"reference":"R7","value":"4.7k","field_layout":{
                    "reference":{"offset":{"x_nm":-2_540_000,"y_nm":-6_350_000},"visible":true,"show_name":false,"rotation":90,"align":"start","height_nm":1_270_000},
                    "value":{"offset":{"x_nm":2_540_000,"y_nm":6_350_000},"visible":true,"show_name":true,"rotation":0,"align":"end","height_nm":1_270_000},
                }}),
            );
            if turn > 0 {
                apply(&mut session, MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":0,"y_nm":0,"rotation":turn as u16 * 90}));
            }
            let before = session.snapshot().unwrap();
            let (expected_turns, expected_mirrored) = schematic::mirror_pose(turn, false, axis);

            apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":axis.as_str()}));
            let after = session.snapshot().unwrap();
            let placement = &after.symbols()[0];
            assert_eq!((placement.turns(), placement.is_mirrored()), (expected_turns, expected_mirrored), "{axis:?} at {turn} turns");
            assert_eq!(placement.id(), before.symbols()[0].id());
            assert_eq!(placement.component_id(), before.symbols()[0].component_id());
            assert_eq!(placement.terminals(), before.symbols()[0].terminals());
            // Literal expectations reflect the local pins about the symbol center, then apply the
            // stored post-mirror turn. Rows are indexed by the pre-mirror turn.
            let expected_pins = match axis {
                MirrorAxis::Horizontal => {
                    [[pin(4, 0), pin(-4, 0)], [pin(0, 4), pin(0, -4)], [pin(-4, 0), pin(4, 0)], [pin(0, -4), pin(0, 4)]][usize::from(turn)]
                }
                MirrorAxis::Vertical => {
                    [[pin(-4, 0), pin(4, 0)], [pin(0, -4), pin(0, 4)], [pin(4, 0), pin(-4, 0)], [pin(0, 4), pin(0, -4)]][usize::from(turn)]
                }
            };
            assert_eq!(placement.pins(), expected_pins, "{axis:?} at {turn} turns");
            assert_eq!(after.reference(placement), "R7");
            assert_eq!(after.component(placement).unwrap().display_value(), "4.7k");
            assert_eq!(placement.field_layout, before.symbols()[0].field_layout, "explicit text intent stays authored");
            let inspected = &session.inspect()["project"]["schematic"]["symbols"][0];
            assert_eq!(inspected["mirrored"], json!(true));
            assert_eq!(inspected["rotation"], json!(u16::from(expected_turns) * 90));

            // Rotation remains a counterclockwise turn of the mirrored drawing rather than a reset.
            apply(&mut session, ROTATE_SYMBOL, json!({"symbol":symbol}));
            let rotated_snapshot = session.snapshot().unwrap();
            let rotated = &rotated_snapshot.symbols()[0];
            assert_eq!((rotated.turns(), rotated.is_mirrored()), ((expected_turns + 1) % 4, true));
            session.apply("edit.undo", &Value::Null).unwrap();

            // The same axis twice restores the complete original snapshot, including fields.
            apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":axis.as_str()}));
            crate::assert_same_content(&before, &session.snapshot().unwrap());
            session.apply("edit.undo", &Value::Null).unwrap();
            crate::assert_same_content(&after, &session.snapshot().unwrap());
            session.apply("edit.undo", &Value::Null).unwrap();
            crate::assert_same_content(&before, &session.snapshot().unwrap());
            session.apply("edit.redo", &Value::Null).unwrap();
            crate::assert_same_content(&after, &session.snapshot().unwrap());
        }
    }
}

/// Attached wires follow the reflected terminal positions through the ordinary identity-preserving
/// edit path for both axes at every supported rotation. Each wire leaves its pin outward along the
/// part's axis. With one pin wired, a mirror that swaps the pins draws that wire across the bare
/// pin and commits. With both pins wired the two routes would lie on top of each other, so a mirror
/// that moves the pins is refused and changes nothing.
#[test]
fn attached_wires_follow_mirrored_pins_without_changing_identities() {
    for turn in 0..4 {
        for axis in [MirrorAxis::Horizontal, MirrorAxis::Vertical] {
            for wired in [1, 2] {
                let mut session = Session::default();
                session.apply("project.new", &json!({"name": "Mirror wires"})).unwrap();
                let symbol = resistor(&mut session);
                if turn > 0 {
                    apply(&mut session, MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":0,"y_nm":0,"rotation":turn as u16 * 90}));
                }
                let placed = session.snapshot().unwrap();
                let symbol_view = &placed.symbols()[0];
                // The part sits at the origin, so four times a pin's offset lies 12 grid steps beyond it.
                let routes = symbol_view
                    .terminals()
                    .iter()
                    .zip(symbol_view.pins())
                    .take(wired)
                    .map(|(terminal, anchor)| (terminal.inspect(), Point { x_nm: anchor.x_nm * 4, y_nm: anchor.y_nm * 4 }))
                    .collect::<Vec<_>>();
                for (from, to) in routes {
                    apply(&mut session, DRAW_WIRE, json!({"from":from,"to":to,"bends":[]}));
                }
                let before = session.snapshot().unwrap();
                // Pins lie on the X axis at even turns; a mirror across that axis leaves them in place.
                let swaps = (axis == MirrorAxis::Horizontal) == (turn % 2 == 0);
                if swaps && wired == 2 {
                    let revision = session.revision();
                    let result = session.apply(MIRROR_SYMBOL, &json!({"symbol":symbol,"axis":axis.as_str(),"expected_revision":revision}));
                    assert!(
                        matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("another net")),
                        "{axis:?} at {turn} turns: {result:?}"
                    );
                    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
                    assert_eq!(session.revision(), revision);
                    continue;
                }
                apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":axis.as_str()}));
                let after = session.snapshot().unwrap();
                assert_eq!(after.symbols()[0].pins() != before.symbols()[0].pins(), swaps, "{axis:?} at {turn} turns");
                assert!(before.same_connectivity(&after), "{axis:?} at {turn} turns");
                assert_eq!(
                    before.wires().iter().map(|wire| wire.endpoints()).collect::<Vec<_>>(),
                    after.wires().iter().map(|wire| wire.endpoints()).collect::<Vec<_>>()
                );
                let pins = after.symbols()[0].pins();
                for wire in after.wires() {
                    let path = after.wire_path(wire);
                    for (endpoint, at) in wire.endpoints().into_iter().zip([path.first().copied(), path.last().copied()]) {
                        if let schematic::WireEndpoint::Terminal(pin) = endpoint {
                            assert_eq!(at, after.terminal_position(pin), "{axis:?} at {turn} turns");
                            let index = after.symbols()[0].unit_definition().pin_index(pin.number()).unwrap();
                            assert_eq!(at, Some(pins[index]), "wire reaches the mirrored pin anchor");
                        }
                    }
                }
            }
        }
    }
}

/// Stale revisions, unknown symbols and malformed axes cannot publish a partial pose.
#[test]
fn invalid_mirror_requests_leave_the_snapshot_and_history_untouched() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Mirror checks"})).unwrap();
    let symbol = resistor(&mut session);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    for params in [
        json!({"symbol":symbol,"axis":"horizontal","expected_revision":revision-1}),
        json!({"symbol":symbol,"axis":"horizontal","expected_revision":revision+1}),
        json!({"symbol":symbol,"axis":"diagonal","expected_revision":revision}),
        json!({"symbol":symbol,"expected_revision":revision}),
        json!({"symbol":"symbol-999","axis":"vertical","expected_revision":revision}),
    ] {
        assert!(session.apply(MIRROR_SYMBOL, &params).is_err(), "{params}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{params}");
    }
}

/// The clipboard retains the mirror flag and keeps the existing paste-rotation composition.
#[test]
fn clipboard_preserves_mirroring_through_paste_rotation() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Mirror clipboard"})).unwrap();
    let symbol = resistor(&mut session);
    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"vertical"}));
    apply(&mut session, ROTATE_SYMBOL, json!({"symbol":symbol}));
    let source = session.snapshot().unwrap();
    let turns = source.symbols()[0].turns();
    assert!(source.symbols()[0].is_mirrored());
    let text = Fragment::capture(&source, &Selection::one_symbol(symbol)).unwrap().to_text().unwrap();
    let fragment = Fragment::from_text(&text).unwrap();
    for quarter_turns in [0, 1, 3] {
        let (pasted, selected) = fragment
            .placed(
                &source,
                Point { x_nm: 30 * GRID_NM, y_nm: 0 },
                source.allocation_high_water() + 1,
                &PasteOptions { quarter_turns, ..PasteOptions::default() },
            )
            .unwrap();
        let id = selected.single_symbol().unwrap();
        let copy = pasted.symbols().iter().find(|copy| copy.id() == id).unwrap();
        assert!(copy.is_mirrored());
        assert_eq!(copy.turns(), (turns + quarter_turns) % 4);
        let numbers =
            |symbol: &schematic::SymbolPlacement| symbol.terminals().iter().map(|terminal| terminal.number().to_owned()).collect::<Vec<_>>();
        assert_eq!(numbers(copy), numbers(&source.symbols()[0]));
    }
}

/// Mirrored placements round-trip through folders and archives. Clearing the last mirror
/// drops its flag while keeping the current sheet format and the original unmirrored bytes.
#[test]
fn mirrored_symbols_round_trip_and_clear_without_changing_format() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Mirror storage"})).unwrap();
    let symbol = resistor(&mut session);
    let before = session.snapshot().unwrap();
    let before_documents = encode_documents(before.clone()).unwrap();
    let sheet_path = before_documents.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();

    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    let mirrored = session.snapshot().unwrap();
    let documents = encode_documents(mirrored.clone()).unwrap();
    let sheet = std::str::from_utf8(&documents[&sheet_path]).unwrap();
    assert!(sheet.contains(crate::persistence::CURRENT_SHEET_FORMAT));
    assert!(sheet.contains("\"mirrored\":true"), "{sheet}");
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    let archive = encode_packed(mirrored.clone()).unwrap();
    assert_eq!(encode_documents(decode_packed(&archive).unwrap().project).unwrap(), documents);

    let mut older = documents.clone();
    older.insert(sheet_path.clone(), sheet.replace(crate::persistence::CURRENT_SHEET_FORMAT, "pcbcraft-sheet/5").into_bytes());
    assert!(decode_documents(&older).unwrap_err().contains("sheet format 6"));

    // The diagnostic single-document codec refuses mirrors instead of silently dropping them.
    let legacy = include_bytes!("../../app/tests/fixtures/two-resistors.pc");
    let mut plain = Session::default();
    plain.open_snapshot(decode(legacy).unwrap());
    let mut single: Value = serde_json::from_slice(legacy).unwrap();
    single["sheet"]["symbols"][0]["mirrored"] = json!(true);
    assert!(decode(&serde_json::to_vec(&single).unwrap()).unwrap_err().contains("mirrored"));
    let plain_symbol = plain.project().unwrap().symbols()[0].id();
    apply(&mut plain, MIRROR_SYMBOL, json!({"symbol":plain_symbol,"axis":"horizontal"}));
    assert!(encode(plain.snapshot().unwrap()).unwrap_err().contains("mirrored"));

    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    let restored = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(restored[&sheet_path], before_documents[&sheet_path]);
    assert_eq!(encode_documents(decode_documents(&restored).unwrap()).unwrap(), restored);
}

/// Place a resistor and an offset power terminal whose pin starts on the resistor's left pin.
fn offset_power_fixture() -> (Session, String, Arc<Project>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Mirror named"})).unwrap();
    let (_, mut docs) = crate::library::bundled_documents().find(|(id, _)| *id == "power").unwrap();
    let mut manifest: Value = serde_json::from_str(&docs["library.json"]).unwrap();
    manifest["id"] = json!("custom-rails");
    docs.insert("library.json".into(), manifest.to_string());
    let mut definition: Value = serde_json::from_str(&docs["symbols/gnd.json"]).unwrap();
    definition["units"][0]["pins"][0]["at_nm"] = json!([2 * GRID_NM, 0]);
    docs.retain(|path, _| path == "library.json");
    docs.insert("symbols/gnd.json".into(), definition.to_string());
    session.execute(crate::library::sources::LOAD, &json!({"source":"custom","documents":docs})).unwrap();

    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":6*GRID_NM,"y_nm":0}));
    let definition = session.libraries().latest_symbol("custom-rails", "gnd").unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({
                "library":"custom-rails","definition":"gnd","definition_revision":definition.revision(),
                "definition_digest":crate::library::sources::symbol_digest(&definition).unwrap(),
                "x_nm":0,"y_nm":0,"expected_revision":session.revision()
            }),
        )
        .unwrap();
    let symbol = session.project().unwrap().symbols()[1].id();
    let before = session.snapshot().unwrap();
    assert!(before.wires().is_empty());
    (session, symbol, before)
}

/// A double mirror removes only the connecting legs that retained named contacts created,
/// restoring the authored wire set even when a power terminal's pin is off center.
#[test]
fn double_mirror_removes_generated_named_contact_legs() {
    let (mut session, symbol, before) = offset_power_fixture();
    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    assert_eq!(session.project().unwrap().wires().len(), 1, "the moved named pin gains a connecting leg");

    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    crate::assert_same_content(&before, &session.snapshot().unwrap());
}

/// Generated-leg provenance survives a folder reopen, so a later mirror removes only that leg
/// and leaves authored routes untouched.
#[test]
fn reopened_project_removes_generated_named_contact_leg_after_mirror() {
    let (mut session, symbol, _) = offset_power_fixture();
    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    assert_eq!(session.project().unwrap().wires().len(), 1);

    apply(&mut session, DRAW_WIRE, json!({"from":{"x_nm":20*GRID_NM,"y_nm":20*GRID_NM},"to":{"x_nm":24*GRID_NM,"y_nm":20*GRID_NM},"bends":[]}));
    let authored = session.project().unwrap().wires()[1].id();
    assert_eq!(session.project().unwrap().wires().len(), 2);

    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let sheet_path = documents.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let sheet = std::str::from_utf8(&documents[&sheet_path]).unwrap();
    assert!(sheet.contains(crate::persistence::CURRENT_SHEET_FORMAT), "{sheet}");
    assert!(sheet.contains("\"generated_legs\": ["), "{sheet}");
    let mut writer = crate::persistence::DocumentsEncoder::new(session.snapshot().unwrap());
    let incremental = (0..256).find_map(|_| writer.step(1).unwrap()).expect("one-record polls finish the sheet");
    assert_eq!(incremental, documents);
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    assert!(encode(session.snapshot().unwrap()).unwrap_err().contains("generated named-contact legs"));

    session.open_snapshot(decode_documents(&documents).unwrap());
    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    let after = session.project().unwrap();
    assert_eq!(after.wires().len(), 1, "only the authored route remains");
    assert_eq!(after.wires()[0].id(), authored);
    assert!(!after.symbols()[1].is_mirrored());
    let restored = encode_documents(session.snapshot().unwrap()).unwrap();
    let restored_sheet = std::str::from_utf8(&restored[&sheet_path]).unwrap();
    assert!(!restored_sheet.contains("generated_legs"), "{restored_sheet}");
    assert!(restored_sheet.contains(crate::persistence::CURRENT_SHEET_FORMAT), "{restored_sheet}");
}

/// Editing a generated leg's route makes it authored again: its stale provenance is dropped
/// on save and a later mirror preserves the edited route.
#[test]
fn edited_generated_leg_becomes_authored_across_reopen() {
    let (mut session, symbol, _) = offset_power_fixture();
    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    let leg = session.project().unwrap().wires()[0].id();

    apply(&mut session, MOVE_WIRE_SEGMENT, json!({"wire":leg,"at":{"x_nm":0,"y_nm":0},"to":{"x_nm":0,"y_nm":2*GRID_NM}}));
    let edited = session.project().unwrap().wires()[0].clone();

    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let sheet_path = documents.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let sheet = std::str::from_utf8(&documents[&sheet_path]).unwrap();
    assert!(!sheet.contains("generated_legs"), "{sheet}");
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);

    session.open_snapshot(decode_documents(&documents).unwrap());
    apply(&mut session, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    let after = session.project().unwrap();
    assert_eq!(after.wires(), &[edited], "the edited route is authored and must survive");
    assert!(!after.symbols()[1].is_mirrored());
}

/// A one-symbol group mirror of an offset power terminal retains its named contact exactly as
/// Mirror Symbol does, generated leg included. Both start at the same revision, so new wire
/// identities match too.
#[test]
fn group_mirror_of_one_offset_power_symbol_matches_mirror_symbol() {
    let (mut single, symbol, _) = offset_power_fixture();
    let (mut group, _, _) = offset_power_fixture();
    apply(&mut single, MIRROR_SYMBOL, json!({"symbol":symbol,"axis":"horizontal"}));
    apply(&mut group, crate::MIRROR_ITEMS, json!({"items":Selection::one_symbol(symbol),"axis":"horizontal"}));
    let (single, group) = (single.project().unwrap(), group.project().unwrap());
    assert_eq!(group.wires().len(), 1, "the moved named pin gains a connecting leg");
    assert_eq!(group.symbols(), single.symbols());
    assert_eq!(group.wires(), single.wires());
    assert_eq!(group.generated_legs, single.generated_legs);
}

/// In one group, an earlier pose can move another pin onto a power terminal's old contact point.
/// The power terminal must keep its original contact, not gain a leg to that pin, so the whole
/// group mirrors with an unchanged netlist.
#[test]
fn group_mirror_captures_named_contacts_before_any_pose() {
    let (mut session, _, _) = offset_power_fixture();
    // A third part widens the group so the resistor's far pin lands on the power pin's old point.
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":12*GRID_NM,"y_nm":0}));
    let before = session.snapshot().unwrap();
    let items = Selection { symbols: before.symbols().iter().map(|symbol| symbol.id()).collect(), ..Selection::default() };
    apply(&mut session, crate::MIRROR_ITEMS, json!({"items":items,"axis":"horizontal"}));
    let after = session.snapshot().unwrap();
    assert_eq!(before.inspect_schematic()["netlist"], after.inspect_schematic()["netlist"]);
}

/// A selected bent route and its interior naming pin reflect together without splitting.
#[test]
fn group_mirror_reflects_bends_through_a_moving_power_contact() {
    let (mut session, power, initial) = offset_power_fixture();
    let first = initial.symbols()[0].id();
    apply(&mut session, MOVE_SYMBOL, json!({"symbol":first,"x_nm":6 * GRID_NM,"y_nm":-8 * GRID_NM}));
    assert!(session.project().unwrap().wires().is_empty());
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":20 * GRID_NM,"y_nm":10 * GRID_NM}));
    let first = session.project().unwrap().symbols()[0].id();
    let last = session.project().unwrap().symbols()[2].id();
    apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"2"},"to":{"symbol":last,"terminal":"1"}}));
    let grid = |x, y| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM };
    let mut authored = (*session.snapshot().unwrap()).clone();
    Arc::make_mut(&mut authored.sheet_mut().wires)[0].bends = Some(vec![grid(10, -4), grid(-4, -4), grid(-4, 0), grid(4, 0), grid(4, 10)]);
    authored.sheet_mut().connectivity = Arc::default();
    authored.named_graph = Arc::default();
    session.change(authored).unwrap();

    let before = session.snapshot().unwrap();
    let wire = before.wires()[0].id();
    let route = before.wire_path(&before.wires()[0]);
    let power_pin = before.symbols()[1].terminals()[0];
    assert_eq!(before.connectivity().net_for(power_pin).unwrap().len(), 3);
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let refused =
        session.apply(MIRROR_ITEMS, &json!({"items":{"symbols":[first,last],"wires":[wire]},"axis":"horizontal","expected_revision":revision}));
    assert!(matches!(refused, Err(CommandError::InvalidParams(message)) if message.contains("power pin")));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    let items = json!({"symbols":[first,power,last],"wires":[wire]});
    apply(&mut session, MIRROR_ITEMS, json!({"items":items,"axis":"horizontal"}));
    let after = session.project().unwrap();
    assert_eq!(after.wires().len(), 1);
    assert_eq!(after.wires()[0].id(), wire);
    assert_eq!(after.wire_path(&after.wires()[0]), route.iter().map(|p| Point { x_nm: 16 * GRID_NM - p.x_nm, y_nm: p.y_nm }).collect::<Vec<_>>(),);
    assert_eq!(before.connectivity().nets, after.connectivity().nets);
    apply(&mut session, MIRROR_ITEMS, json!({"items":items,"axis":"horizontal"}));
    assert_eq!(session.project().unwrap().wire_path(&session.project().unwrap().wires()[0]), route);
}

/// One millimetre in schematic units.
const MM: i64 = 1_000_000;

/// R1 at (70, 80) mm and D1 at `led`, with a global GND label on D1 pin 2, and with `wired`,
/// R1 pin 2 wired to D1 pin 1.
fn led_with_ground_label(wired: bool, led: Point) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Label on pin"})).unwrap();
    for (definition, at) in [("resistor", Point { x_nm: 70 * MM, y_nm: 80 * MM }), ("led", led)] {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":definition,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    let [resistor, led] = [0, 1].map(|index| session.project().unwrap().symbols()[index].id());
    if wired {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":resistor,"terminal":"2"},"to":{"symbol":led,"terminal":"1"}}));
    }
    let pin = session.project().unwrap().symbols()[1].pins()[1];
    apply(&mut session, net_labels::ADD, json!({"name":"GND","style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm}));
    session
}

/// A label stays put when its part turns or mirrors in place. If that leaves the label on
/// another pin of the part, the pin would silently join the label's net, so the edit is refused
/// with the label and pin named, leaving revision, snapshot and history. Mirror Symbol, a group
/// mirror of the part alone (with its origin on the grid, so the pivot is the origin) and a
/// second quarter turn share the rule; a first quarter turn only leaves the label behind and commits.
#[test]
fn turning_or_mirroring_a_part_never_puts_a_label_on_another_pin() {
    let reported = Point { x_nm: 95 * MM, y_nm: 95 * MM };
    let on_grid = Point { x_nm: 75 * GRID_NM, y_nm: 75 * GRID_NM };
    for wired in [true, false] {
        for (led_at, command) in [(reported, MIRROR_SYMBOL), (on_grid, MIRROR_ITEMS)] {
            let mut session = led_with_ground_label(wired, led_at);
            let led = session.project().unwrap().symbols()[1].id();
            let before = session.snapshot().unwrap();
            let revision = session.revision();
            let history = (session.undo.len(), session.redo.len());
            let target = if command == MIRROR_SYMBOL { json!({"symbol":led}) } else { json!({"items":{"symbols":[led],"wires":[]}}) };
            let mut params = json!({"axis":"horizontal","expected_revision":revision});
            params.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
            let result = session.apply(command, &params);
            assert!(
                matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("Label GND would land on pin 1 of D1")),
                "wired {wired} {command}: {result:?}"
            );
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!((session.undo.len(), session.redo.len()), history);
        }
        let mut session = led_with_ground_label(wired, reported);
        let led = session.project().unwrap().symbols()[1].id();
        apply(&mut session, ROTATE_SYMBOL, json!({"symbol":led}));
        let result = session.apply(ROTATE_SYMBOL, &json!({"symbol":led,"expected_revision":session.revision()}));
        assert!(matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("join two nets")), "wired {wired}: {result:?}");
    }
}

/// A transistor at the origin whose base, at (-4, 0) grid steps, is wired to pin 2 of a resistor
/// at (-20, -8) along the derived route (-4, 0), (-10, 0), (-10, -8), (-16, -8), with a local
/// label MID partway along it at (-7, 0). Returns the session and the transistor's ID.
fn label_on_followed_wire() -> (Session, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Label on a followed wire"})).unwrap();
    for (definition, x, y) in [("npn", 0, 0), ("resistor", -20, -8)] {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":definition,"x_nm":x * GRID_NM,"y_nm":y * GRID_NM}));
    }
    let project = session.project().unwrap();
    let (base, end) = (project.symbols()[0].terminals()[0], project.symbols()[1].terminals()[1]);
    let transistor = project.symbols()[0].id();
    apply(&mut session, CONNECT_PINS, json!({"from":base.inspect(),"to":end.inspect()}));
    apply(&mut session, net_labels::ADD, json!({"name":"MID","style":"local","x_nm":-7 * GRID_NM,"y_nm":0}));
    (session, transistor)
}

/// Turning or mirroring a part in place keeps a label that sat partway along a wire following
/// one of its pins: Rotate Symbol, Mirror Symbol and a group mirror of the part alone keep the
/// wire's old route through the label, with a short leg to the pin's new place, as a move does.
/// Redrawn from its ends alone, the wire would miss the label, which would silently leave the net.
#[test]
fn turning_or_mirroring_a_part_keeps_labels_on_its_following_wires() {
    for (command, axis) in [(ROTATE_SYMBOL, None), (MIRROR_SYMBOL, Some("horizontal")), (MIRROR_ITEMS, Some("horizontal"))] {
        let (mut session, transistor) = label_on_followed_wire();
        let before = session.snapshot().unwrap();
        let label = before.net_labels()[0].clone();
        let base = before.symbols()[0].terminals()[0];
        let (label_end, base_end) = (schematic::WireEndpoint::NetLabel(label.id), schematic::WireEndpoint::Terminal(base));
        assert!(crate::wire::path_contains_point(&before.wire_path(&before.wires()[0]), label.at));
        let nets = before.connectivity();
        assert!(nets.net_index_for_endpoint(label_end).is_some());
        assert_eq!(nets.net_index_for_endpoint(label_end), nets.net_index_for_endpoint(base_end));

        let mut params = if command == MIRROR_ITEMS { json!({"items":{"symbols":[transistor],"wires":[]}}) } else { json!({"symbol":transistor}) };
        if let Some(axis) = axis {
            params["axis"] = json!(axis);
        }
        apply(&mut session, command, params);
        let after = session.snapshot().unwrap();
        assert_ne!(after.terminal_position(base), before.terminal_position(base), "{command}");
        let path = after.wire_path(&after.wires()[0]);
        assert!(crate::wire::path_contains_point(&path, label.at), "{command}: {path:?}");
        assert!(after.terminal_position(base).is_some_and(|at| path.first() == Some(&at) || path.last() == Some(&at)), "{command}: {path:?}");
        let nets = after.connectivity();
        assert!(nets.net_index_for_endpoint(label_end).is_some(), "{command}");
        assert_eq!(nets.net_index_for_endpoint(label_end), nets.net_index_for_endpoint(base_end), "{command}");
        assert_eq!(before.inspect_schematic()["netlist"], after.inspect_schematic()["netlist"], "{command}");
    }
}

/// Mirroring a part back, or turning it full circle, restores the following wire's route through
/// the label instead of stacking a leg to each earlier pin place on it.
#[test]
fn mirroring_back_or_turning_full_circle_restores_a_kept_route() {
    for (command, axis, times) in [(MIRROR_SYMBOL, Some("horizontal"), 2), (MIRROR_ITEMS, Some("horizontal"), 2), (ROTATE_SYMBOL, None, 4)] {
        let (mut session, transistor) = label_on_followed_wire();
        let before = session.snapshot().unwrap();
        let route = before.wire_path(&before.wires()[0]);
        for _ in 0..times {
            let mut params =
                if command == MIRROR_ITEMS { json!({"items":{"symbols":[transistor],"wires":[]}}) } else { json!({"symbol":transistor}) };
            if let Some(axis) = axis {
                params["axis"] = json!(axis);
            }
            apply(&mut session, command, params);
        }
        let after = session.snapshot().unwrap();
        assert_eq!(after.wire_path(&after.wires()[0]), route, "{command}");
        assert_eq!(before.inspect_schematic()["netlist"], after.inspect_schematic()["netlist"], "{command}");
    }
}

/// The reported case in the bundled two-LED example: D1's anode wire from R1 carries LED_A partway
/// along. Turning D1 in place keeps that wire on LED_A, so R1 pin 2 and D1 pin 1 stay on LED_A.
#[test]
fn turning_an_example_led_keeps_its_anode_label() {
    let mut session = Session::default();
    session.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../examples/dual-led.pc")).unwrap().project);
    let before = session.snapshot().unwrap();
    let led = before.symbols().iter().find(|symbol| before.reference(symbol) == "D1").unwrap().clone();
    let label = before.net_labels().iter().find(|label| label.name == "LED_A").unwrap().clone();
    let (label_end, anode) = (schematic::WireEndpoint::NetLabel(label.id), schematic::WireEndpoint::Terminal(led.terminals()[0]));
    let nets = before.connectivity();
    assert_eq!(nets.net_index_for_endpoint(label_end), nets.net_index_for_endpoint(anode));

    apply(&mut session, ROTATE_SYMBOL, json!({"symbol":led.id()}));
    let after = session.snapshot().unwrap();
    assert_ne!(after.symbols().iter().find(|symbol| symbol.id() == led.id()).unwrap().rotation, led.rotation);
    let nets = after.connectivity();
    assert!(nets.net_index_for_endpoint(label_end).is_some());
    assert_eq!(nets.net_index_for_endpoint(label_end), nets.net_index_for_endpoint(anode));
    assert_eq!(before.inspect_schematic()["netlist"], after.inspect_schematic()["netlist"]);
}

/// The reported case in the bundled two-LED example: mirroring D1 top to bottom swaps its pins
/// along the wires from R1 and to the COL_A junction. The anode wire would then run over the
/// cathode, and the two nets' wires would lie on top of each other until healing joined them, so
/// the mirror is refused, also as a group mirror, and leaves revision, snapshot and history.
#[test]
fn mirroring_an_example_led_across_its_wires_is_refused() {
    for command in [MIRROR_SYMBOL, MIRROR_ITEMS] {
        let mut session = Session::default();
        session.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../examples/dual-led.pc")).unwrap().project);
        let before = session.snapshot().unwrap();
        let led = before.symbols().iter().find(|symbol| before.reference(symbol) == "D1").unwrap().id();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let mut params = if command == MIRROR_SYMBOL { json!({"symbol":led}) } else { json!({"items":{"symbols":[led],"wires":[]}}) };
        params["axis"] = json!("vertical");
        params["expected_revision"] = json!(revision);
        let result = session.apply(command, &params);
        assert!(
            matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("another net") && message.contains("Reroute the wire first")),
            "{command}: {result:?}"
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()), "{command}");
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
}

/// An overlap the routes already had exempts only that stretch. A resistor's pin 1 wire bends
/// down to (-20, 20) grid steps, and a separate wire of another net, drawn without healing, shares
/// its stretch at x = -20 and also runs along y = 0 between the pins. Mirroring the resistor moves
/// pin 1 to x = 4, so the followed wire's first leg would lie along that other wire at y = 0: a
/// new overlap, refused even though the old one at x = -20 remains.
#[test]
fn an_old_overlap_does_not_exempt_a_new_one_between_the_same_wires() {
    let at = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM});
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Overlap"})).unwrap();
    let symbol = resistor(&mut session);
    apply(&mut session, DRAW_WIRE, json!({"from":{"symbol":symbol,"terminal":"1"},"to":at(-20, 20),"bends":[at(-4, 10), at(-20, 10)]}));
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"from":at(-2, -10),"to":at(-20, 18),"bends":[at(-2, 0), at(2, 0), at(2, 12), at(-20, 12)],"auto_heal":false}),
    );
    let before = session.snapshot().unwrap();
    let mut params = json!({"symbol":symbol,"axis":"horizontal"});
    params["expected_revision"] = json!(session.revision());
    let result = session.apply(MIRROR_SYMBOL, &params);
    assert!(matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("lie along a wire")), "{result:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An old overlap that two legs of the followed route covered together stays allowed as one
/// stretch. Pin 1's wire doubles back along y = 0, sharing x = -9..-4 and -6..-2 with a separate
/// wire drawn without healing; after the mirror the first leg shares x = -9..-2 with it, which
/// the two old stretches already cover, so the mirror goes through.
#[test]
fn an_old_overlap_split_over_two_legs_stays_allowed() {
    let at = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM});
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Split overlap"})).unwrap();
    let symbol = resistor(&mut session);
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"from":{"symbol":symbol,"terminal":"1"},"to":at(-2, -10),"bends":[at(-10, 0), at(-10, 10), at(-6, 10), at(-6, 0), at(-2, 0)],"auto_heal":false}),
    );
    apply(&mut session, DRAW_WIRE, json!({"from":at(-9, 0),"to":at(-4, -5),"bends":[at(-2, 0), at(-2, 5), at(-4, 5)],"auto_heal":false}));
    let mut params = json!({"symbol":symbol,"axis":"horizontal"});
    params["expected_revision"] = json!(session.revision());
    let result = session.apply(MIRROR_SYMBOL, &params);
    assert!(result.is_ok(), "{result:?}");
}

/// A hierarchical label on a pin connects it, and it stays put like a text label when its part
/// mirrors or turns in place. With label A on pin 1 and B on pin 2 and no wires, a mirror would
/// swap the pins' nets, so Mirror Symbol, a group mirror of the part alone and a half turn by
/// two quarter turns are refused with the label named, leaving revision, snapshot and history.
#[test]
fn turning_or_mirroring_a_part_never_puts_a_hierarchical_label_on_another_pin() {
    /// A resistor at the origin with hierarchical label A on its pin 1 and B on its pin 2.
    fn labelled() -> (Session, String) {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name": "Ports on pins"})).unwrap();
        let symbol = resistor(&mut session);
        let pins = session.project().unwrap().symbols()[0].pins();
        for (name, at) in [("A", pins[0]), ("B", pins[1])] {
            apply(&mut session, crate::hierarchy::ADD_LABEL, json!({"name":name,"direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
        let project = session.project().unwrap();
        let graph = project.electrical_connectivity();
        let nets: Vec<_> =
            project.hierarchical_labels().iter().map(|label| graph.net_index_for_endpoint(schematic::WireEndpoint::Label(label.id))).collect();
        let pins: Vec<_> = project.symbols()[0].terminals().into_iter().map(|pin| graph.net_index_for(pin)).collect();
        assert!(nets.iter().all(Option::is_some));
        assert_eq!(nets, pins, "each label connects the pin it sits on");
        (session, symbol)
    }
    for command in [MIRROR_SYMBOL, MIRROR_ITEMS] {
        let (mut session, symbol) = labelled();
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let target = if command == MIRROR_SYMBOL { json!({"symbol":symbol}) } else { json!({"items":{"symbols":[symbol],"wires":[]}}) };
        let mut params = json!({"axis":"horizontal","expected_revision":revision});
        params.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
        let result = session.apply(command, &params);
        assert!(
            matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("Hierarchical label") && message.contains("join two nets")),
            "{command}: {result:?}"
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
    let (mut session, symbol) = labelled();
    apply(&mut session, ROTATE_SYMBOL, json!({"symbol":symbol}));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let result = session.apply(ROTATE_SYMBOL, &json!({"symbol":symbol,"expected_revision":revision}));
    assert!(
        matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("Hierarchical label") && message.contains("join two nets")),
        "{result:?}"
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
}
