//! Moving and rotating share one candidate and transaction, including deliberate disconnection.
use super::*;
use crate::{MIRROR_ITEMS, ROTATE_SYMBOL};

/// Build two original pin-to-free-end routes through the public command path.
fn wired_symbol() -> Session {
    let mut s = session();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let pins = s.project().unwrap().symbols()[0].terminals();
    for (pin, to) in pins.into_iter().zip([p(-20, 0), p(20, 0)]) {
        run(&mut s, DRAW_WIRE, json!({"from":pin.inspect(),"to":to,"bends":[]}));
    }
    s
}

/// Preview, command, undo and persistence agree for connected/disconnected moves and rotations
/// in place. No intermediate rotated symbol or moved wires enter history.
#[test]
fn symbol_transform_preview_and_commit_are_one_atomic_edit() {
    for disconnect in [false, true] {
        for auto_heal in [false, true] {
            for (to, degrees) in [(p(0, 0), 90), (p(0, 12), 270)] {
                let mut s = wired_symbol();
                let before = s.snapshot().unwrap();
                let symbol = before.symbols()[0].clone();
                let paths: Vec<_> = before.wires().iter().map(|wire| before.wire_path(wire)).collect();
                let preview =
                    before.transformed_symbol(&symbol.id(), to, Some((degrees / 90) as u8), None, disconnect, s.revision(), auto_heal).unwrap();
                assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
                run(
                    &mut s,
                    MOVE_SYMBOL,
                    json!({"symbol":symbol.id(),"x_nm":to.x_nm,"y_nm":to.y_nm,"rotation":degrees,"disconnect":disconnect,"auto_heal":auto_heal}),
                );
                let after = s.snapshot().unwrap();
                crate::assert_same_content(&Arc::new(preview), &after);
                assert_eq!((after.symbols()[0].position, after.symbols()[0].rotation), (to, (degrees / 90) as u8));
                if disconnect {
                    assert_eq!(after.wires().iter().map(|wire| after.wire_path(wire)).collect::<Vec<_>>(), paths);
                    assert!(after.wires().iter().all(|wire| wire.terminals().iter().all(|pin| pin.symbol != symbol.ordinal)));
                } else {
                    assert!(before.same_connectivity(&after));
                    assert_eq!(
                        before.wires().iter().map(|wire| wire.endpoints()).collect::<Vec<_>>(),
                        after.wires().iter().map(|wire| wire.endpoints()).collect::<Vec<_>>()
                    );
                }
                let saved = persistence::encode_documents(after.clone()).unwrap();
                assert_eq!(persistence::encode_documents(persistence::decode_documents(&saved).unwrap()).unwrap(), saved);
                s.apply("edit.undo", &Value::Null).unwrap();
                crate::assert_same_content(&before, &s.snapshot().unwrap());
                s.apply("edit.redo", &Value::Null).unwrap();
                crate::assert_same_content(&after, &s.snapshot().unwrap());
            }
        }
    }
}

/// Omitted orientation retains the current pose, identical poses do not disconnect or add
/// history, and invalid/stale transforms cannot publish partial geometry.
#[test]
fn symbol_transform_defaults_noops_and_rejections_preserve_history() {
    let mut s = wired_symbol();
    let symbol = s.project().unwrap().symbols()[0].id();
    run(&mut s, MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":0,"y_nm":0,"rotation":90}));
    run(&mut s, MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":0,"y_nm":p(0,12).y_nm}));
    assert_eq!(s.project().unwrap().symbols()[0].rotation, 1);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    run(&mut s, MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":0,"y_nm":p(0,12).y_nm,"rotation":90,"disconnect":true}));
    assert_eq!(s.revision(), revision);
    for params in [
        json!({"symbol":symbol,"x_nm":0,"y_nm":0,"rotation":45,"expected_revision":revision}),
        json!({"symbol":symbol,"x_nm":0,"y_nm":0,"rotation":180,"expected_revision":revision-1}),
        json!({"symbol":symbol,"x_nm":i64::MAX,"y_nm":0,"rotation":180,"expected_revision":revision}),
    ] {
        assert!(s.apply(MOVE_SYMBOL, &params).is_err());
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    assert!(before.transformed_symbol(&symbol, p(0, 0), Some(4), None, false, revision, true).is_err());
    assert_eq!(crate::command(MOVE_SYMBOL).unwrap().to_json()["params"]["properties"]["rotation"]["enum"], json!([0, 90, 180, 270]));
}

/// Cleanup after a pose must allow a merge at the vacated marked coordinate and still refuse
/// a merge at the moved pin. Exercise downstream merge behavior for translation/rotation/mirror.
#[test]
fn posed_marker_policy_tracks_cleanup_contacts() {
    for (to, rotation, mirrored) in [(p(0, 12), 0, false), (p(0, 0), 2, false), (p(0, 0), 0, true)] {
        let mut s = session();
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
        let symbol = s.project().unwrap().symbols()[0].clone();
        run(&mut s, crate::no_connect::SET, json!({"target":{"part":symbol.component_id(),"terminal":"1"},"marked":true}));
        let before = s.snapshot().unwrap();
        let terminal = WireEndpoint::Terminal(symbol.terminals()[0]);
        let old = before.endpoint_position(terminal).unwrap();
        let mut edit = Edit::new(&before, s.revision());
        edit.pose_symbol(0, to, rotation, mirrored).unwrap();
        let new = edit.project.endpoint_position(terminal).unwrap();
        assert_ne!(new, old);
        let a = edit.free(old).unwrap();
        let b = edit.free(old).unwrap();
        edit.merge(a, b).unwrap();
        let a = edit.free(new).unwrap();
        let b = edit.free(new).unwrap();
        assert!(edit.merge(a, b).unwrap_err().to_string().contains("no-connect"));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
}

/// A resistor with a local net label `SIG` exactly on its first pin, and a wire from that pin to
/// a free end when `wired`.
fn labelled_symbol(wired: bool) -> Session {
    let mut s = session();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols()[0].clone();
    let (pin, at) = (symbol.terminals()[0], symbol.pins()[0]);
    if wired {
        run(&mut s, DRAW_WIRE, json!({"from":pin.inspect(),"to":p(-20, 0),"bends":[]}));
    }
    run(&mut s, crate::net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    s
}

/// Whether the net label `name` is on the net of the first symbol's pin `pin`.
fn labelled(project: &Project, name: &str, pin: usize) -> bool {
    let nets = project.connectivity();
    let label = project.net_labels().iter().find(|label| label.name == name).unwrap();
    let net = nets.net_index_for_endpoint(WireEndpoint::NetLabel(label.id));
    net.is_some() && net == nets.net_index_for(project.symbols()[0].terminals()[pin])
}

/// A moved part takes along an unselected label that only touches its pin and adds no wire. A
/// label where a followed wire ends stays there, on that wire's kept route. Either way the pin
/// keeps its net, Undo restores the sheet and M leaves the label.
#[test]
fn a_label_on_a_moved_pin_travels_with_the_part() {
    for wired in [false, true] {
        for auto_heal in [false, true] {
            let (dx, dy) = (p(3, 0).x_nm, p(0, 10).y_nm);
            let edits = |id: &str, disconnect: bool| {
                [
                    (MOVE_SYMBOL, json!({"symbol":id,"x_nm":dx,"y_nm":dy,"auto_heal":auto_heal,"disconnect":disconnect})),
                    (MOVE_ITEMS, json!({"items":{"symbols":[id]},"dx_nm":dx,"dy_nm":dy,"auto_heal":auto_heal,"disconnect":disconnect})),
                ]
            };
            for index in 0..2 {
                let mut s = labelled_symbol(wired);
                let before = s.snapshot().unwrap();
                let id = before.symbols()[0].id();
                let (command, params) = edits(&id, false)[index].clone();
                let case = format!("{command} wired {wired} heal {auto_heal}");
                run(&mut s, command, params);
                let after = s.snapshot().unwrap();
                let expected = if wired { before.net_labels()[0].at } else { after.symbols()[0].pins()[0] };
                assert_eq!(after.net_labels()[0].at, expected, "{case}");
                assert_ne!(after.symbols()[0].pins()[0], before.symbols()[0].pins()[0], "{case}");
                assert!(labelled(&after, "SIG", 0), "{case}");
                assert!(wired || after.wires().is_empty(), "{case}");
                s.apply("edit.undo", &Value::Null).unwrap();
                crate::assert_same_content(&before, &s.snapshot().unwrap());
                let (command, params) = edits(&id, true)[index].clone();
                run(&mut s, command, params);
                let left = s.project().unwrap();
                assert_eq!(left.net_labels()[0].at, before.net_labels()[0].at, "{case}");
                assert_eq!(left.connectivity().net_index_for(left.symbols()[0].terminals()[0]), None, "{case}");
            }
        }
    }
}

/// Labels on neighbouring pins each keep their own pin when the part moves by exactly the pin
/// pitch, so that one pin lands where the other label was, also when one label is selected.
#[test]
fn labels_keep_their_pins_when_a_part_moves_by_its_pin_pitch() {
    for selected in [false, true] {
        let mut s = labelled_symbol(false);
        let symbol = s.project().unwrap().symbols()[0].clone();
        let pins = symbol.pins();
        run(&mut s, crate::net_labels::ADD, json!({"name":"OTHER","style":"local","x_nm":pins[1].x_nm,"y_nm":pins[1].y_nm}));
        let label = s.project().unwrap().net_labels()[0].object_id();
        let items = json!({"symbols":[symbol.id()],"net_labels":if selected { vec![label] } else { vec![] }});
        for dx in [pins[1].x_nm - pins[0].x_nm, pins[0].x_nm - pins[1].x_nm] {
            run(&mut s, MOVE_ITEMS, json!({"items":items,"dx_nm":dx,"dy_nm":0}));
            let p = s.project().unwrap();
            assert!(labelled(p, "SIG", 0) && labelled(p, "OTHER", 1), "selected {selected}");
            assert!(!labelled(p, "SIG", 1) && !labelled(p, "OTHER", 0), "selected {selected}");
            assert_eq!(p.wires().len(), 0, "selected {selected}");
        }
    }
}

/// A selected wire that moves with its part does not hold the unselected label between them.
#[test]
fn a_label_travels_when_the_wire_on_its_pin_moves_too() {
    let mut s = labelled_symbol(true);
    let before = s.snapshot().unwrap();
    let items = json!({"symbols":[before.symbols()[0].id()],"wires":[before.wires()[0].id()]});
    run(&mut s, MOVE_ITEMS, json!({"items":items,"dx_nm":p(3, 0).x_nm,"dy_nm":p(0, 10).y_nm}));
    let after = s.project().unwrap();
    assert_eq!(after.net_labels()[0].at, after.symbols()[0].pins()[0]);
    assert!(labelled(after, "SIG", 0));
    assert_eq!(after.wires().len(), 1);
}

/// A label that something else holds stays, and the moved pin is joined to it by a wire: here a
/// wire that runs through the pin's point without ending on the pin.
#[test]
fn a_label_held_by_a_passing_wire_stays_and_is_wired_to_the_moved_pin() {
    let mut s = labelled_symbol(false);
    let (id, at) = (s.project().unwrap().symbols()[0].id(), s.project().unwrap().net_labels()[0].at);
    let [above, below] = [-6, 6].map(|dy| Point { x_nm: at.x_nm, y_nm: at.y_nm + p(0, dy).y_nm });
    draw(&mut s, above, below);
    assert!(labelled(s.project().unwrap(), "SIG", 0));
    let wires = s.project().unwrap().wires().len();
    run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":[id]},"dx_nm":p(10, 0).x_nm,"dy_nm":0}));
    let p = s.project().unwrap();
    assert_eq!(p.net_labels()[0].at, at);
    assert!(labelled(p, "SIG", 0));
    assert!(p.wires().len() >= wires);
}

/// A part that turns, or mirrors with another part, leaves an unselected label in place and keeps
/// its pin joined to it by a wire, with or without another wire on the pin. Undo restores the
/// sheet.
#[test]
fn a_turned_pin_stays_joined_to_a_label_left_at_its_old_point() {
    for wired in [false, true] {
        let edits = |id: &str, other: &str| {
            [(ROTATE_SYMBOL, json!({"symbol":id})), (MIRROR_ITEMS, json!({"items":{"symbols":[id, other]},"axis":"vertical"}))]
        };
        for index in 0..edits("", "").len() {
            let mut s = labelled_symbol(wired);
            run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(30, 10).x_nm,"y_nm":p(30, 10).y_nm}));
            let before = s.snapshot().unwrap();
            let label = before.net_labels()[0].clone();
            let (command, params) = edits(&before.symbols()[0].id(), &before.symbols()[1].id())[index].clone();
            run(&mut s, command, params);
            let after = s.snapshot().unwrap();
            let case = format!("{command} wired {wired}");
            assert_eq!(after.net_labels()[0], label, "{case}");
            assert!(labelled(&before, "SIG", 0) && labelled(&after, "SIG", 0), "{case}");
            assert_eq!(after.connectivity().nets.len(), before.connectivity().nets.len(), "{case}");
            assert_ne!(before.symbols()[0].pins(), after.symbols()[0].pins(), "{case}");
            let saved = persistence::encode_documents(after.clone()).unwrap();
            assert_eq!(persistence::encode_documents(persistence::decode_documents(&saved).unwrap()).unwrap(), saved, "{case}");
            s.apply("edit.undo", &Value::Null).unwrap();
            crate::assert_same_content(&before, &s.snapshot().unwrap());
        }
    }
}

/// Two labelled pins of one part keep their own nets through a turn, and turning back puts the
/// pins on their labels again and drops both wires.
#[test]
fn label_wires_stay_apart_and_go_away_when_the_part_turns_back() {
    let mut s = labelled_symbol(false);
    let symbol = s.project().unwrap().symbols()[0].clone();
    let at = symbol.pins()[1];
    run(&mut s, crate::net_labels::ADD, json!({"name":"OTHER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let home = symbol.position;
    for (degrees, wires) in [(90, 2), (0, 0)] {
        run(&mut s, MOVE_SYMBOL, json!({"symbol":symbol.id(),"x_nm":home.x_nm,"y_nm":home.y_nm,"rotation":degrees}));
        let p = s.project().unwrap();
        assert!(labelled(p, "SIG", 0) && labelled(p, "OTHER", 1), "{degrees}");
        assert!(!labelled(p, "SIG", 1) && !labelled(p, "OTHER", 0), "{degrees}");
        assert_eq!(p.wires().len(), wires, "{degrees}");
    }
}

/// A wire drawn by hand from a pin to a label keeps its route when a turn puts the pin on the
/// label, unless healing is on, which takes its loop away. A wire on the route that an automatic
/// one takes goes away either way.
#[test]
fn a_drawn_wire_keeps_its_route_when_its_pin_turns_onto_the_label() {
    for (detour, auto_heal) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut s = session();
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
        let symbol = s.project().unwrap().symbols()[0].clone();
        let turn = |degrees: u32| json!({"symbol":symbol.id(),"x_nm":0,"y_nm":0,"rotation":degrees,"auto_heal":auto_heal});
        run(&mut s, MOVE_SYMBOL, turn(90));
        let at = s.project().unwrap().symbols()[0].pins()[0];
        run(&mut s, MOVE_SYMBOL, turn(0));
        let from = s.project().unwrap().symbols()[0].pins()[0];
        run(&mut s, crate::net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        let label = WireEndpoint::NetLabel(s.project().unwrap().net_labels()[0].id);
        let far = from.x_nm + p(-10, 0).x_nm;
        let x_nm = if detour { far } else { (from.x_nm + at.x_nm) / 2 };
        let bends = [from.y_nm, at.y_nm].map(|y_nm| Point { x_nm, y_nm });
        run(&mut s, DRAW_WIRE, json!({"from":symbol.terminals()[0].inspect(),"to":label.inspect(),"bends":bends,"auto_heal":false}));
        run(&mut s, MOVE_SYMBOL, turn(90));
        let after = s.project().unwrap();
        assert!(labelled(after, "SIG", 0), "detour {detour} heal {auto_heal}");
        assert_eq!(after.wires().len(), usize::from(detour && !auto_heal), "detour {detour} heal {auto_heal}");
        if let Some(wire) = after.wires().first() {
            assert!(after.wire_path(wire).iter().any(|point| point.x_nm == far), "the drawn detour is kept");
        }
        let saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&saved).unwrap()).unwrap(), saved, "detour {detour}");
    }
}

/// A label selected together with its part was moved on purpose, so landing both on a label of
/// another net is not refused as a carried label would be, for both kinds of label.
#[test]
fn a_selected_label_moves_onto_another_label_without_a_carried_label_review() {
    for port in [false, true] {
        let mut s = session();
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
        let symbol = s.project().unwrap().symbols()[0].clone();
        let (at, to) = (symbol.pins()[0], p(0, 10));
        if port {
            run(&mut s, crate::hierarchy::ADD_LABEL, json!({"name":"SIG","direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm}));
        } else {
            run(&mut s, crate::net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
        let p = s.project().unwrap();
        let port_id = p.hierarchical_labels().first().map(|label| format!("label-{}", label.id));
        let items = json!({
            "symbols":[symbol.id()],
            "net_labels":p.net_labels().iter().map(|label| label.object_id()).collect::<Vec<_>>(),
            "hierarchical_labels":port_id.into_iter().collect::<Vec<_>>()
        });
        run(&mut s, crate::net_labels::ADD, json!({"name":"OTHER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm + to.y_nm}));
        run(&mut s, MOVE_ITEMS, json!({"items":items,"dx_nm":to.x_nm,"dy_nm":to.y_nm}));
        assert!(labelled(s.project().unwrap(), "OTHER", 0), "port {port}");
    }
}

/// Two labelled parts with a wire drawn between the labels themselves move together: both labels
/// travel and the wire keeps ending on them.
#[test]
fn a_wire_between_two_carried_labels_moves_with_them() {
    for auto_heal in [false, true] {
        let mut s = labelled_symbol(false);
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":p(0, 10).y_nm}));
        let at = s.project().unwrap().symbols()[1].pins()[0];
        run(&mut s, crate::net_labels::ADD, json!({"name":"OTHER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        let labels: Vec<_> = s.project().unwrap().net_labels().iter().map(|label| WireEndpoint::NetLabel(label.id)).collect();
        run(&mut s, DRAW_WIRE, json!({"from":labels[0].inspect(),"to":labels[1].inspect(),"bends":[],"auto_heal":false}));
        let before = s.snapshot().unwrap();
        assert_eq!(before.wires()[0].endpoints(), [labels[0], labels[1]]);
        let ids: Vec<_> = before.symbols().iter().map(|symbol| symbol.id()).collect();
        run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":ids},"dx_nm":p(6, 0).x_nm,"dy_nm":p(0, 3).y_nm,"auto_heal":auto_heal}));
        let after = s.project().unwrap();
        for index in 0..2 {
            assert_eq!(after.net_labels()[index].at, after.symbols()[index].pins()[0], "heal {auto_heal}");
        }
        assert_eq!(after.wires().len(), 1, "heal {auto_heal}");
        let nets = after.connectivity();
        let pin = |index: usize| nets.net_index_for(after.symbols()[index].terminals()[0]);
        assert!(pin(0).is_some() && pin(0) == pin(1), "heal {auto_heal}");
    }
}

/// A half turn puts the other pin on the label it leaves; the wire back would short the part, so
/// the turn is refused, for a net label and a hierarchical label.
#[test]
fn a_half_turn_that_would_short_the_part_through_its_label_is_refused() {
    for port in [false, true] {
        let mut s = session();
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
        let symbol = s.project().unwrap().symbols()[0].clone();
        let at = symbol.pins()[0];
        if port {
            run(&mut s, crate::hierarchy::ADD_LABEL, json!({"name":"SIG","direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm}));
        } else {
            run(&mut s, crate::net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
        let (before, revision) = (s.snapshot().unwrap(), s.revision());
        let turn = json!({"symbol":symbol.id(),"x_nm":0,"y_nm":0,"rotation":180,"expected_revision":revision});
        let error = s.apply(MOVE_SYMBOL, &turn).unwrap_err().to_string();
        assert!(error.contains("SIG would land on pin 2 of R1 and join two nets"), "port {port}: {error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "port {port}");
    }
}

/// Which labels travel does not depend on the order in which the wires were drawn: a label that
/// stays holds the wire to it, which in turn holds the label at its other end.
#[test]
fn carried_labels_do_not_depend_on_wire_order() {
    let mut results = Vec::new();
    for held_first in [false, true] {
        let mut s = labelled_symbol(false);
        let symbol = s.project().unwrap().symbols()[0].clone();
        let pins = symbol.pins();
        run(&mut s, crate::net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":pins[1].x_nm,"y_nm":pins[1].y_nm}));
        let labels: Vec<_> = s.project().unwrap().net_labels().iter().map(|label| WireEndpoint::NetLabel(label.id)).collect();
        for held in [held_first, !held_first] {
            let from = labels[0].inspect();
            let to = if held { json!(Point { x_nm: pins[0].x_nm, y_nm: pins[0].y_nm + p(0, -10).y_nm }) } else { labels[1].inspect() };
            run(&mut s, DRAW_WIRE, json!({"from":from,"to":to,"bends":[],"auto_heal":false}));
        }
        run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":[symbol.id()]},"dx_nm":0,"dy_nm":p(0, 10).y_nm}));
        let after = s.project().unwrap();
        let at: Vec<_> = after.net_labels().iter().map(|label| label.at).collect();
        assert_eq!(at, pins, "held first {held_first}: both labels stay");
        let nets = after.connectivity();
        for (label, pin) in labels.iter().zip(after.symbols()[0].terminals()) {
            assert!(nets.net_index_for(pin).is_some(), "held first {held_first}");
            assert_eq!(nets.net_index_for_endpoint(*label), nets.net_index_for(pin), "held first {held_first}");
        }
        results.push(at);
    }
    assert_eq!(results[0], results[1]);
}

/// A label carried onto a label of another net joins the two, so the move is refused as a landing
/// pin's would be, until `join_nets` accepts it. A label of the same name joins nothing new.
#[test]
fn a_carried_label_that_joins_another_net_is_reviewed() {
    let to = p(0, 10);
    for name in ["OTHER", "SIG"] {
        let mut s = labelled_symbol(false);
        let symbol = s.project().unwrap().symbols()[0].clone();
        let at = symbol.pins()[0];
        run(&mut s, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":at.x_nm + to.x_nm,"y_nm":at.y_nm + to.y_nm}));
        let before = s.snapshot().unwrap();
        for (command, params) in [
            (MOVE_SYMBOL, json!({"symbol":symbol.id(),"x_nm":to.x_nm,"y_nm":to.y_nm})),
            (MOVE_ITEMS, json!({"items":{"symbols":[symbol.id()]},"dx_nm":to.x_nm,"dy_nm":to.y_nm})),
        ] {
            if name == "OTHER" {
                let (mut refused, revision) = (params.clone(), s.revision());
                refused["expected_revision"] = json!(revision);
                let error = s.apply(command, &refused).unwrap_err();
                assert!(matches!(&error, CommandError::JoinsNets { message, .. } if message.contains("pin 1 of R1")), "{command}: {error:?}");
                assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{command}");
                assert_eq!(s.revision(), revision, "{command}");
            }
            let mut accepted = params;
            accepted["join_nets"] = json!(name == "OTHER");
            run(&mut s, command, accepted);
            assert!(labelled(s.project().unwrap(), name, 0), "{command} {name}");
            s.apply("edit.undo", &Value::Null).unwrap();
        }
    }
}

/// A pin can reach past the range labels are stored in, so a move that would carry its label there
/// is refused, by both move commands, and one that stops short of it saves and reopens.
#[test]
fn a_label_is_not_carried_past_the_schematic_bounds() {
    let mut s = labelled_symbol(false);
    let symbol = s.project().unwrap().symbols()[0].clone();
    let edge = -(crate::schematic::MAX_CENTER_NM / p(1, 0).x_nm) * p(1, 0).x_nm;
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    for (command, params) in [
        (MOVE_SYMBOL, json!({"symbol":symbol.id(),"x_nm":edge,"y_nm":0,"expected_revision":revision})),
        (MOVE_ITEMS, json!({"items":{"symbols":[symbol.id()]},"dx_nm":edge,"dy_nm":0,"expected_revision":revision})),
    ] {
        let error = s.apply(command, &params).unwrap_err().to_string();
        assert!(error.contains("leave the schematic bounds"), "{command}: {error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{command}");
    }
    let inside = edge + symbol.position.x_nm - symbol.pins()[0].x_nm;
    run(&mut s, MOVE_SYMBOL, json!({"symbol":symbol.id(),"x_nm":inside,"y_nm":0}));
    assert!(labelled(s.project().unwrap(), "SIG", 0));
    let saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    persistence::decode_documents(&saved).unwrap();
}

/// A sheet pin does not connect a part's pin by touch, so a part moved onto a wire that ends on
/// one is refused instead of being left silently unconnected there.
#[test]
fn a_pin_landing_on_a_wire_end_at_a_sheet_pin_is_not_left_unconnected() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target().id();
    run(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":main,"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    run(&mut s, crate::hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"PORT","direction":"input","x_nm":0,"y_nm":0}));
    let (end, at) = s.project().unwrap().hierarchy_endpoints().find(|(end, _)| matches!(end, WireEndpoint::SheetPin(_))).unwrap();
    let away = Point { x_nm: at.x_nm + p(-20, 0).x_nm, y_nm: at.y_nm };
    run(&mut s, DRAW_WIRE, json!({"sheet":main,"from":end.inspect(),"to":away,"bends":[]}));
    run(&mut s, PLACE_SYMBOL, json!({"sheet":main,"definition":"resistor","x_nm":at.x_nm + p(60, 0).x_nm,"y_nm":at.y_nm + p(0, 60).y_nm}));
    let symbol = s.project().unwrap().symbols()[0].clone();
    let pin = symbol.pins()[0];
    let to = Point { x_nm: symbol.position.x_nm + at.x_nm - pin.x_nm, y_nm: symbol.position.y_nm + at.y_nm - pin.y_nm };
    let before = s.snapshot().unwrap();
    let error =
        s.apply(MOVE_SYMBOL, &json!({"sheet":main,"symbol":symbol.id(),"x_nm":to.x_nm,"y_nm":to.y_nm,"expected_revision":s.revision()})).unwrap_err();
    assert!(error.to_string().contains("separate coincident fixed pins"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// When other nets close in every way out of the label, a turn is refused and changes nothing.
#[test]
fn a_turn_without_a_clear_route_to_the_label_is_refused() {
    let mut s = labelled_symbol(false);
    let (symbol, at) = (s.project().unwrap().symbols()[0].id(), s.project().unwrap().net_labels()[0].at);
    let beside = |dx: i64, dy: i64| Point { x_nm: at.x_nm + p(dx, 0).x_nm, y_nm: at.y_nm + p(0, dy).y_nm };
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        // The wire beside the part's body turns aside, so that it stays off the other pin.
        let to = if dx == 1 { beside(1, 3) } else { beside(3 * dx, 3 * dy) };
        draw(&mut s, beside(dx, dy), to);
    }
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    let error = s.apply(ROTATE_SYMBOL, &json!({"symbol":symbol,"expected_revision":revision})).unwrap_err();
    assert!(error.to_string().contains("every route between"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
}
