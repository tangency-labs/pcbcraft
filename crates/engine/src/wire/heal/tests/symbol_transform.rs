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

/// A part whose pin sits on an unselected label keeps that contact through every connected
/// edit, with or without a wire on the pin; undo restores the sheet and M still leaves the label.
#[test]
fn a_moved_pin_stays_joined_to_a_label_left_at_its_old_point() {
    for wired in [false, true] {
        for auto_heal in [false, true] {
            let edits = |id: &str, other: &str| {
                let items = json!({"symbols":[id]});
                [
                    (MOVE_SYMBOL, json!({"symbol":id,"x_nm":p(3, 10).x_nm,"y_nm":p(3, 10).y_nm,"auto_heal":auto_heal})),
                    (MOVE_ITEMS, json!({"items":items,"dx_nm":p(0, 10).x_nm,"dy_nm":p(0, 10).y_nm,"auto_heal":auto_heal})),
                    (ROTATE_SYMBOL, json!({"symbol":id})),
                    (MIRROR_ITEMS, json!({"items":{"symbols":[id, other]},"axis":"vertical"})),
                ]
            };
            for index in 0..edits("", "").len() {
                let mut s = labelled_symbol(wired);
                run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(30, 10).x_nm,"y_nm":p(30, 10).y_nm}));
                let before = s.snapshot().unwrap();
                let label = before.net_labels()[0].clone();
                let (command, params) = edits(&before.symbols()[0].id(), &before.symbols()[1].id())[index].clone();
                run(&mut s, command, params);
                let after = s.snapshot().unwrap();
                let case = format!("{command} wired {wired} heal {auto_heal}");
                assert_eq!(after.net_labels()[0], label, "{case}");
                assert!(labelled(&before, "SIG", 0) && labelled(&after, "SIG", 0), "{case}");
                assert_eq!(after.connectivity().nets.len(), before.connectivity().nets.len(), "{case}");
                assert_ne!(before.symbols()[0].pins(), after.symbols()[0].pins(), "{case}");
                let saved = persistence::encode_documents(after.clone()).unwrap();
                assert_eq!(persistence::encode_documents(persistence::decode_documents(&saved).unwrap()).unwrap(), saved, "{case}");
                s.apply("edit.undo", &Value::Null).unwrap();
                crate::assert_same_content(&before, &s.snapshot().unwrap());
            }
            let mut s = labelled_symbol(wired);
            let id = s.project().unwrap().symbols()[0].id();
            run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":[id]},"dx_nm":0,"dy_nm":p(0, 10).y_nm,"disconnect":true}));
            let p = s.project().unwrap();
            let nets = p.connectivity();
            assert_eq!(nets.net_index_for(p.symbols()[0].terminals()[0]), None);
            assert_eq!(p.wires().len(), usize::from(wired));
        }
    }
}

/// Moving the part back puts the pin on the label again, and two labelled pins keep their own
/// nets through a turn.
#[test]
fn a_label_wire_goes_away_on_return_and_two_labels_stay_apart() {
    let mut s = labelled_symbol(false);
    let before = s.snapshot().unwrap();
    let id = before.symbols()[0].id();
    for (dy, wires) in [(10, 1), (-10, 0)] {
        run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":[id]},"dx_nm":0,"dy_nm":p(0, dy).y_nm}));
        let p = s.project().unwrap();
        assert!(labelled(p, "SIG", 0));
        assert_eq!(p.wires().len(), wires);
    }
    let at = before.symbols()[0].pins()[1];
    run(&mut s, crate::net_labels::ADD, json!({"name":"OTHER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    run(&mut s, ROTATE_SYMBOL, json!({"symbol":id}));
    let turned = s.project().unwrap();
    assert!(labelled(turned, "SIG", 0) && labelled(turned, "OTHER", 1));
    assert!(!labelled(turned, "SIG", 1) && !labelled(turned, "OTHER", 0));
    assert_eq!(turned.wires().len(), 2);
}
