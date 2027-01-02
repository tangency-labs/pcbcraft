//! Pins of a placed or moved part that land on the pins of another part.
use super::*;
use crate::{CommandError, ROTATE_SYMBOL, schematic::Terminal};

/// Add the keys of `more` to a command's parameters.
fn with(params: &mut Value, more: Value) {
    for (key, value) in more.as_object().unwrap() {
        params[key] = value.clone();
    }
}

/// Place a resistor with its center at `at`. Its pins lie 4 units to the left and right.
fn resistor(s: &mut Session, at: Point, landing: Value) -> Result<(), CommandError> {
    let mut params = json!({"definition":"resistor","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()});
    with(&mut params, landing);
    s.apply(PLACE_SYMBOL, &params).map(|_| ())
}

/// Pin 1 or 2 of the placed symbol at `index`.
fn pin(s: &Session, index: usize, number: usize) -> Terminal {
    s.project().unwrap().symbols()[index].terminals()[number - 1]
}

fn joined(s: &Session, a: Terminal, b: Terminal) -> bool {
    let nets = s.project().unwrap().connectivity();
    nets.net_index_for(a).is_some_and(|net| nets.net_index_for(b) == Some(net))
}

fn move_to(s: &mut Session, index: usize, at: Point, landing: Value) -> Result<(), CommandError> {
    let id = s.project().unwrap().symbols()[index].id();
    let mut params = json!({"symbol":id,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()});
    with(&mut params, landing);
    s.apply(MOVE_SYMBOL, &params).map(|_| ())
}

/// An edit that fails leaves the project and its history alone.
fn refused(s: &mut Session, edit: impl FnOnce(&mut Session) -> Result<(), CommandError>) -> CommandError {
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    let error = edit(s).unwrap_err();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    error
}

/// Placing and moving connect touching pins in either order, in one step that Undo takes back and that
/// survives saving. Moving the part away with its connections draws the join out into a wire.
#[test]
fn touching_pins_connect_when_a_part_is_placed_or_moved() {
    for first in [p(0, 0), p(8, 0)] {
        let mut s = session();
        resistor(&mut s, first, json!({})).unwrap();
        let before = s.snapshot().unwrap();
        let second = if first == p(0, 0) { p(8, 0) } else { p(0, 0) };
        resistor(&mut s, second, json!({})).unwrap();
        let (left, right) = if first == p(0, 0) { (0, 1) } else { (1, 0) };
        assert!(joined(&s, pin(&s, left, 2), pin(&s, right, 1)));
        assert_eq!(s.project().unwrap().connectivity().nets.len(), 1);
        let documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
        let reopened = persistence::decode_documents(&documents).unwrap();
        assert_eq!(reopened.connectivity().nets, s.project().unwrap().connectivity().nets);
        assert_eq!(persistence::encode_documents(reopened).unwrap(), documents);
        s.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &s.snapshot().unwrap());
        s.apply("edit.redo", &Value::Null).unwrap();
        assert!(joined(&s, pin(&s, left, 2), pin(&s, right, 1)));
    }
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(20, 10), json!({})).unwrap();
    for auto_heal in [true, false] {
        let params = json!({"symbol":s.project().unwrap().symbols()[1].id(),"x_nm":p(8,0).x_nm,"y_nm":0,"auto_heal":auto_heal});
        run(&mut s, MOVE_SYMBOL, params);
        assert!(joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
        move_to(&mut s, 1, p(20, 10), json!({})).unwrap();
        assert!(joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)), "the join follows as a wire");
        s.apply("edit.undo", &Value::Null).unwrap();
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(!joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
    }
}

/// A bare pin joins the net of the pin it lands on, whichever of the two moves. Two nets of their own are
/// joined only when asked; the refusal names both.
#[test]
fn two_nets_join_only_when_asked() {
    let mut s = session();
    for at in [p(0, 0), p(20, 10), p(40, 20)] {
        resistor(&mut s, at, json!({})).unwrap();
    }
    draw(&mut s, p(4, 0), p(4, -6));
    let wired = pin(&s, 0, 2);
    move_to(&mut s, 1, p(8, 0), json!({})).unwrap();
    assert!(joined(&s, wired, pin(&s, 1, 1)), "a bare pin joins a wired one");
    s.apply("edit.undo", &Value::Null).unwrap();
    move_to(&mut s, 0, p(12, 10), json!({})).unwrap();
    assert!(joined(&s, wired, pin(&s, 1, 1)), "a wired pin takes a bare one along");
    s.apply("edit.undo", &Value::Null).unwrap();

    draw(&mut s, p(16, 10), p(16, 16));
    let error = refused(&mut s, |s| move_to(s, 1, p(8, 0), json!({})));
    let details = error.details();
    assert_eq!(details["reason"], "joins_nets", "{error}");
    let merges = details["merges"].as_array().unwrap();
    assert_eq!(merges.len(), 1);
    assert_eq!(merges[0]["pin"], pin(&s, 1, 1).inspect());
    assert!(merges[0]["nets"][0].is_string() && merges[0]["nets"][1].is_string(), "{details}");
    assert_ne!(merges[0]["nets"][0], merges[0]["nets"][1]);
    move_to(&mut s, 1, p(8, 0), json!({"join_nets":true})).unwrap();
    assert!(joined(&s, wired, pin(&s, 1, 1)));
}

/// `connect_pins: false` leaves the pins apart, and so does everything that does not move one onto the other: opening
/// the project, an edit elsewhere and moving both parts together.
#[test]
fn pins_left_apart_stay_apart() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(8, 0), json!({"connect_pins":false})).unwrap();
    let apart = |s: &Session| assert!(s.project().unwrap().connectivity().nets.is_empty());
    apart(&s);
    let documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(persistence::decode_documents(&documents).unwrap());
    apart(&s);
    let ids: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":ids,"wires":[]},"dx_nm":p(4,0).x_nm,"dy_nm":0}));
    apart(&s);
    resistor(&mut s, p(40, 0), json!({})).unwrap();
    apart(&s);
}

/// Unconnected pins on top of each other leave open which one is meant, and a no-connect marker says that
/// nothing is; neither edit is made.
#[test]
fn stacks_and_no_connect_markers_refuse_a_join() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(8, 0), json!({"connect_pins":false})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":p(4,20).x_nm,"y_nm":p(4,20).y_nm,"rotation":90,"expected_revision":s.revision()}))
        .unwrap();
    for at in [p(4, 4), p(4, -4)] {
        assert!(refused(&mut s, |s| move_to(s, 2, at, json!({}))).to_string().contains("coincident"));
    }
    let params = json!({"from":pin(&s,0,2).inspect(),"to":pin(&s,1,1).inspect()});
    run(&mut s, crate::CONNECT_PINS, params);
    move_to(&mut s, 2, p(4, 4), json!({})).unwrap();
    assert_eq!(s.project().unwrap().connectivity().nets.len(), 1);
    assert_eq!(s.project().unwrap().connectivity().nets[0].len(), 3);

    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, crate::no_connect::SET, json!({"target":{"part":part,"terminal":"2"},"marked":true}));
    assert!(refused(&mut s, |s| resistor(s, p(8, 0), json!({}))).to_string().contains("no-connect"));
    resistor(&mut s, p(8, 0), json!({"connect_pins":false})).unwrap();
}

/// A part dropped onto a wire that ends on two other parts' pins takes the wire's place, so that it is
/// connected at both ends and not shorted.
#[test]
fn a_part_in_place_of_a_wire_connects_to_the_pins_at_its_ends() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(16, 0), json!({})).unwrap();
    let params = json!({"from":pin(&s,0,2).inspect(),"to":pin(&s,1,1).inspect(),"bends":[]});
    run(&mut s, DRAW_WIRE, params);
    resistor(&mut s, p(8, 0), json!({})).unwrap();
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 2, 1)));
    assert!(joined(&s, pin(&s, 2, 2), pin(&s, 1, 1)));
    assert!(!joined(&s, pin(&s, 2, 1), pin(&s, 2, 2)));
}

/// Turning a part in place connects a pin that comes to lie on another one.
#[test]
fn a_turned_part_connects() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(4, 4), json!({})).unwrap();
    assert!(s.project().unwrap().connectivity().nets.is_empty());
    let params = json!({"symbol":s.project().unwrap().symbols()[1].id()});
    run(&mut s, ROTATE_SYMBOL, params);
    let nets = &s.project().unwrap().connectivity().nets;
    assert_eq!(nets.len(), 1);
    assert!(nets[0].contains(&pin(&s, 0, 2)));
}

/// A connected pin that lands on a wire of another net is refused like one that lands on a pin, and one
/// refusal lists every pair of nets. A loose wire without a name is free to take.
#[test]
fn one_refusal_lists_every_merge_with_wires_and_pins() {
    let mut s = session();
    for at in [p(0, 0), p(0, 10), p(30, 0)] {
        resistor(&mut s, at, json!({})).unwrap();
    }
    draw(&mut s, p(4, 0), p(4, -6));
    draw(&mut s, p(4, 10), p(16, 10));
    draw(&mut s, p(26, 0), p(26, 6));
    draw(&mut s, p(34, 0), p(34, 6));
    draw(&mut s, p(40, 40), p(50, 40));
    move_to(&mut s, 2, p(36, 40), json!({})).unwrap();
    assert_eq!(s.project().unwrap().connectivity().nets.iter().filter(|net| !net.is_empty()).count(), 4, "the loose wire joins one net");
    s.apply("edit.undo", &Value::Null).unwrap();

    let error = refused(&mut s, |s| move_to(s, 2, p(12, 10), json!({})));
    assert_eq!(error.details()["merges"].as_array().unwrap().len(), 2, "{error}");
    let error = refused(&mut s, |s| move_to(s, 2, p(8, 0), json!({})));
    assert_eq!(error.details()["merges"].as_array().unwrap().len(), 1, "{error}");
    move_to(&mut s, 2, p(8, 0), json!({"join_nets":true})).unwrap();
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 2, 1)));
}

/// Pasted parts connect to the pins they land on in the paste's own Undo step. One refusal lists every
/// merge, and leaves the sheet as it was; wires under the pasted pins are left alone.
#[test]
fn pasted_parts_connect_to_the_pins_they_land_on() {
    let mut s = session();
    for at in [p(0, 0), p(0, 10), p(40, 0), p(40, 10)] {
        resistor(&mut s, at, json!({})).unwrap();
    }
    let ids: Vec<_> = s.project().unwrap().symbols()[2..].iter().map(|symbol| symbol.id()).collect();
    let wires: Vec<_> = [0, 10].map(|y| (p(36, y), p(36, y - 4))).into();
    for (from, to) in &wires {
        draw(&mut s, *from, *to);
    }
    let copied: Vec<_> = s.project().unwrap().wires().iter().map(|wire| wire.id()).collect();
    let paste = |s: &mut Session, wires: &[String], landing: Value| {
        let items = json!({"items":{"symbols":ids,"wires":wires},"expected_revision":s.revision()});
        let text = s.execute(crate::clipboard::COPY, &items).unwrap()["clipboard"].as_str().unwrap().to_owned();
        let anchor = crate::clipboard::Fragment::from_text(&text).unwrap().anchor();
        let mut params = json!({"text":text,"x_nm":anchor.x_nm - p(32, 0).x_nm,"y_nm":anchor.y_nm,"expected_revision":s.revision()});
        with(&mut params, landing);
        s.apply(crate::clipboard::PASTE, &params).map(|_| ())
    };
    let before = s.snapshot().unwrap();
    paste(&mut s, &[], json!({})).unwrap();
    for (old, new) in [(0, 4), (1, 5)] {
        assert!(joined(&s, pin(&s, old, 2), pin(&s, new, 1)));
    }
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    paste(&mut s, &[], json!({"connect_pins":false})).unwrap();
    assert!(!joined(&s, pin(&s, 0, 2), pin(&s, 4, 1)));
    s.apply("edit.undo", &Value::Null).unwrap();

    for y in [0, 10] {
        draw(&mut s, p(4, y), p(10, y));
    }
    let error = refused(&mut s, |s| paste(s, &copied, json!({})));
    assert_eq!(error.details()["merges"].as_array().unwrap().len(), 2, "{error}");
    paste(&mut s, &copied, json!({"join_nets":true})).unwrap();
    for (old, new) in [(0, 4), (1, 5)] {
        assert!(joined(&s, pin(&s, old, 2), pin(&s, new, 1)));
    }
}

/// Place a label at `at`.
fn label(s: &mut Session, name: &str, at: Point) {
    run(s, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
}

/// A label on a pin joins whatever lands there by itself. That is still a merge to review, and one
/// that can be accepted, for a connected move with and without route cleanup.
#[test]
fn a_wired_pin_joins_a_labelled_pin_only_when_asked() {
    for auto_heal in [true, false] {
        let mut s = session();
        resistor(&mut s, p(0, 0), json!({})).unwrap();
        resistor(&mut s, p(20, 10), json!({})).unwrap();
        label(&mut s, "GND", p(4, 0));
        draw(&mut s, p(16, 10), p(16, 16));
        let error = refused(&mut s, |s| move_to(s, 1, p(8, 0), json!({"auto_heal":auto_heal})));
        let merges = error.details()["merges"].clone();
        assert_eq!(merges.as_array().map(Vec::len), Some(1), "{error}");
        assert!(merges[0]["nets"].as_array().unwrap().contains(&json!("GND")), "{merges}");
        move_to(&mut s, 1, p(8, 0), json!({"auto_heal":auto_heal,"join_nets":true})).unwrap();
        let nets = s.project().unwrap().electrical_connectivity();
        let net = nets.net_index_for(pin(&s, 1, 1));
        assert!(net.is_some() && net == nets.net_index_for(pin(&s, 0, 2)));
    }
}

/// A wire between two pins of one part makes a net of its own, so another wired pin asks before it
/// joins.
#[test]
fn a_wire_between_one_parts_pins_is_a_net_to_review() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(20, 10), json!({})).unwrap();
    let bends = json!([p(-4, 6), p(4, 6)]);
    let params = json!({"from":pin(&s,0,1).inspect(),"to":pin(&s,0,2).inspect(),"bends":bends});
    run(&mut s, DRAW_WIRE, params);
    draw(&mut s, p(16, 10), p(16, 16));
    let error = refused(&mut s, |s| move_to(s, 1, p(8, 0), json!({})));
    assert_eq!(error.details()["reason"], "joins_nets", "{error}");
    move_to(&mut s, 1, p(8, 0), json!({"join_nets":true})).unwrap();
}

/// Mirroring a group connects its pins where they land on a part that stays, unless told not to.
#[test]
fn mirrored_groups_connect_where_their_pins_land() {
    for (landing, connected) in [(json!({}), true), (json!({"connect_pins":false}), false)] {
        let mut s = session();
        // The first two parts are centred on x = 10 and swap sides, so pins of the first and the third meet at x = 24.
        for at in [p(0, 0), p(20, 10), p(28, 0)] {
            resistor(&mut s, at, json!({})).unwrap();
        }
        let ids: Vec<_> = s.project().unwrap().symbols()[..2].iter().map(|symbol| symbol.id()).collect();
        let mut params = json!({"items":{"symbols":ids,"wires":[]},"axis":"horizontal"});
        with(&mut params, landing);
        run(&mut s, crate::MIRROR_ITEMS, params);
        assert_eq!(s.project().unwrap().symbols()[0].position, p(20, 0));
        let nets = s.project().unwrap().connectivity();
        assert_eq!(nets.nets.len(), usize::from(connected));
    }
}

/// Without links to the pins at its ends, a wire cannot give way to the part dropped on it, so it stays.
#[test]
fn a_wire_stays_when_a_part_on_it_is_left_apart() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(16, 0), json!({})).unwrap();
    let params = json!({"from":pin(&s,0,2).inspect(),"to":pin(&s,1,1).inspect(),"bends":[]});
    run(&mut s, DRAW_WIRE, params);
    resistor(&mut s, p(8, 0), json!({"connect_pins":false})).unwrap();
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
    assert!(s.project().unwrap().connectivity().net_index_for(pin(&s, 2, 1)).is_none());
}

/// An edit of a part's fields that also turns or moves it takes the same two choices.
#[test]
fn field_edits_with_a_new_pose_take_the_landing_choices() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(20, 10), json!({})).unwrap();
    draw(&mut s, p(4, 0), p(4, -6));
    draw(&mut s, p(16, 10), p(16, 16));
    let edit = |s: &mut Session, landing: Value| {
        let id = s.project().unwrap().symbols()[1].id();
        let mut params = json!({"symbol":id,"reference":"R9","value":"1k","x_nm":p(8,0).x_nm,"y_nm":0,"expected_revision":s.revision()});
        with(&mut params, landing);
        s.apply(crate::SET_SYMBOL_FIELDS, &params).map(|_| ())
    };
    assert_eq!(refused(&mut s, |s| edit(s, json!({}))).details()["reason"], "joins_nets");
    edit(&mut s, json!({"connect_pins":false})).unwrap();
    assert!(!joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
    s.apply("edit.undo", &Value::Null).unwrap();
    edit(&mut s, json!({"join_nets":true})).unwrap();
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
}

/// A new part has no nets of its own, so placing one never asks: neither a resistor on a wired pin nor a
/// ground symbol on one when the sheet already has a ground net.
#[test]
fn placing_a_part_joins_without_a_review() {
    let mut s = session();
    for at in [p(0, 0), p(0, 10), p(0, 20)] {
        resistor(&mut s, at, json!({})).unwrap();
    }
    for y in [0, 10, 20] {
        draw(&mut s, p(4, y), p(4, y - 4));
    }
    resistor(&mut s, p(8, 0), json!({})).unwrap();
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 3, 1)));
    for y in [10, 20] {
        super::named_contacts::power(&mut s, p(4, y));
    }
    let nets = s.project().unwrap().electrical_connectivity();
    let ground = nets.net_index_for(pin(&s, 1, 2));
    assert!(ground.is_some() && ground == nets.net_index_for(pin(&s, 2, 2)));
}

/// A pin turned onto another part's labelled pin is one contact to review: the label does not refuse it a
/// second time once the join is accepted, and a pin without a net of its own connects at once.
#[test]
fn a_turned_pin_connects_to_a_labelled_pin() {
    for wired in [true, false] {
        let mut s = session();
        resistor(&mut s, p(0, 0), json!({})).unwrap();
        resistor(&mut s, p(4, 4), json!({})).unwrap();
        label(&mut s, "GND", p(4, 0));
        if wired {
            draw(&mut s, p(0, 4), p(0, 10));
            draw(&mut s, p(8, 4), p(8, 10));
        }
        let turn = |s: &mut Session, landing: Value| {
            let mut params = json!({"symbol":s.project().unwrap().symbols()[1].id(),"expected_revision":s.revision()});
            with(&mut params, landing);
            s.apply(ROTATE_SYMBOL, &params).map(|_| ())
        };
        if wired {
            assert_eq!(refused(&mut s, |s| turn(s, json!({}))).details()["reason"], "joins_nets");
        }
        turn(&mut s, if wired { json!({"join_nets":true}) } else { json!({}) }).unwrap();
        let nets = s.project().unwrap().electrical_connectivity();
        let net = nets.net_index_for(pin(&s, 0, 2)).unwrap();
        assert!([1, 2].iter().any(|&number| nets.net_index_for(pin(&s, 1, number)) == Some(net)), "wired {wired}");
    }
}

/// A label on the other pin does not connect one that is marked as not connected.
#[test]
fn a_marked_pin_does_not_turn_onto_a_labelled_pin() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(4, 4), json!({})).unwrap();
    label(&mut s, "GND", p(4, 0));
    let part = s.project().unwrap().symbols()[1].component_id();
    for terminal in ["1", "2"] {
        run(&mut s, crate::no_connect::SET, json!({"target":{"part":part,"terminal":terminal},"marked":true}));
    }
    let turn = |s: &mut Session| {
        let params = json!({"symbol":s.project().unwrap().symbols()[1].id(),"expected_revision":s.revision()});
        s.apply(ROTATE_SYMBOL, &params).map(|_| ())
    };
    let error = refused(&mut s, turn);
    assert!(error.to_string().contains("no-connect"), "{error}");
}

/// A power symbol that gets a new Value and a new place in one edit is reviewed under its new name.
#[test]
fn a_renamed_power_symbol_lands_under_its_new_name() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(30, 20), json!({})).unwrap();
    label(&mut s, "GND", p(4, 0));
    super::named_contacts::power(&mut s, p(34, 20));
    super::named_contacts::power(&mut s, p(60, 20));
    let edit = |s: &mut Session, index: usize, value: &str, at: Point| {
        let project = s.project().unwrap();
        let symbol = &project.symbols()[index];
        let (id, reference) = (symbol.id(), project.reference(symbol));
        s.apply(
            crate::SET_SYMBOL_FIELDS,
            &json!({"symbol":id,"reference":reference,"value":value,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}),
        )
        .map(|_| ())
    };
    for index in [2, 3] {
        let at = s.project().unwrap().symbols()[index].position;
        edit(&mut s, index, "VCC", at).unwrap();
    }
    let symbol = &s.project().unwrap().symbols()[3];
    let (position, from) = (symbol.position, symbol.pins()[0]);
    let at = Point { x_nm: p(4, 0).x_nm + position.x_nm - from.x_nm, y_nm: position.y_nm - from.y_nm };
    // As an inspection would leave it.
    s.project().unwrap().connectivity();
    assert_eq!(refused(&mut s, |s| edit(s, 3, "VCC", at)).details()["reason"], "joins_nets");
    edit(&mut s, 3, "GND", at).unwrap();
    let nets = s.project().unwrap().electrical_connectivity();
    assert_eq!(nets.net_index_for(pin(&s, 3, 1)), nets.net_index_for(pin(&s, 0, 2)));
    assert_ne!(nets.net_index_for(pin(&s, 3, 1)), nets.net_index_for(pin(&s, 2, 1)));
}

/// A pasted wired pin that lands on a labelled pin joins its net to the label's, so the paste asks first.
/// A pasted net that already has the label's name is the same net.
#[test]
fn a_pasted_wired_pin_on_a_labelled_pin_asks_first() {
    for named in [false, true] {
        let mut s = session();
        resistor(&mut s, p(0, 0), json!({})).unwrap();
        resistor(&mut s, p(40, 0), json!({})).unwrap();
        label(&mut s, "GND", p(4, 0));
        draw(&mut s, p(36, 0), p(36, -4));
        let mut items = json!({"symbols":[s.project().unwrap().symbols()[1].id()],"wires":[s.project().unwrap().wires()[0].id()]});
        if named {
            label(&mut s, "GND", p(36, -4));
            items["net_labels"] = json!([s.project().unwrap().net_labels()[1].object_id()]);
        }
        let copy = json!({"items":items,"expected_revision":s.revision()});
        let text = s.execute(crate::clipboard::COPY, &copy).unwrap()["clipboard"].as_str().unwrap().to_owned();
        let anchor = crate::clipboard::Fragment::from_text(&text).unwrap().anchor();
        let paste = |s: &mut Session, landing: Value| {
            let mut params = json!({"text":text,"x_nm":anchor.x_nm - p(32, 0).x_nm,"y_nm":anchor.y_nm,"expected_revision":s.revision()});
            with(&mut params, landing);
            s.apply(crate::clipboard::PASTE, &params).map(|_| ())
        };
        if !named {
            let error = refused(&mut s, |s| paste(s, json!({})));
            let merges = error.details()["merges"].clone();
            assert_eq!(merges.as_array().map(Vec::len), Some(1), "{error}");
            assert!(merges[0]["nets"].as_array().unwrap().contains(&json!("GND")), "{merges}");
        }
        paste(&mut s, if named { json!({}) } else { json!({"join_nets":true}) }).unwrap();
        let nets = s.project().unwrap().electrical_connectivity();
        assert_eq!(nets.net_index_for(pin(&s, 2, 1)), nets.net_index_for(pin(&s, 0, 2)));
    }
}

/// Where other wires cross at the pins that a run joins, a part on the run can't be left apart: the edit is
/// refused, so the run keeps its pins.
#[test]
fn crossing_wires_do_not_cost_a_run_its_pins() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(16, 0), json!({})).unwrap();
    let params = json!({"from":pin(&s,0,2).inspect(),"to":pin(&s,1,1).inspect(),"bends":[]});
    run(&mut s, DRAW_WIRE, params);
    for (from, to) in [(-20, 4), (-30, 12)] {
        draw(&mut s, p(from, -6), p(from, 6));
        let wire = s.project().unwrap().wires().last().unwrap().id();
        // Moved as a selection, a wire crosses a pin that has a net without joining it.
        run(&mut s, crate::MOVE_ITEMS, json!({"items":{"symbols":[],"wires":[wire]},"dx_nm":p(to - from,0).x_nm,"dy_nm":0}));
    }
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
    let error = refused(&mut s, |s| resistor(s, p(8, 0), json!({"connect_pins":false})));
    assert!(error.to_string().contains("coincident"), "{error}");
}

/// Accepting joined nets covers the pins that land, not a wire of another pin that follows across the same
/// marker.
#[test]
fn accepting_a_landing_does_not_accept_a_wire_swept_over_the_marker() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    resistor(&mut s, p(-16, 10), json!({})).unwrap();
    label(&mut s, "GND", p(4, 0));
    let params = json!({"from":pin(&s,1,2).inspect(),"to":p(2,20),"bends":[p(2,10)]});
    run(&mut s, DRAW_WIRE, params);
    // Both pins are wired: a wire would be led around an unconnected pin and miss the marker.
    let params = json!({"from":pin(&s,1,1).inspect(),"to":p(-24,10),"bends":[]});
    run(&mut s, DRAW_WIRE, params);
    let error = refused(&mut s, |s| move_to(s, 1, p(8, 0), json!({"auto_heal":false,"join_nets":true})));
    assert!(error.to_string().contains("would run through GND"), "{error}");
}

/// Linking touching pins when the sheet is already at MAX_WIRES fails atomically with the named
/// wires limit diagnostic.
#[test]
fn touching_pin_link_at_wire_limit_reports_named_limit() {
    let mut s = session();
    resistor(&mut s, p(0, 0), json!({})).unwrap();
    let mut project = s.project().unwrap().clone();
    let mut high = project.allocation_high_water();
    let mut wires = Vec::with_capacity(MAX_WIRES);
    let mut junctions = BTreeMap::new();
    for idx in 0..MAX_WIRES {
        let col = (idx as i64) % 64;
        let row = (idx as i64) / 64 + 10;
        high += 1;
        let a = high;
        junctions.insert(a, p(col * 6, row * 4));
        high += 1;
        let b = high;
        junctions.insert(b, p(col * 6 + 2, row * 4));
        high += 1;
        wires.push(Wire { ordinal: high, endpoints: [WireEndpoint::Junction(a), WireEndpoint::Junction(b)], bends: Some(Vec::new()), locked: false });
    }
    let sheet = project.sheet_mut();
    sheet.wires = Arc::new(wires);
    sheet.junctions = Arc::new(junctions);
    sheet.connectivity = Arc::default();
    project.named_graph = Arc::default();
    project.numeric_id_high_water = Some(high);
    s.open_snapshot(Arc::new(project));

    let error = refused(&mut s, |s| resistor(s, p(8, 0), json!({})));
    assert_eq!(error, CommandError::CapExceeded(format!("limit wires ({MAX_WIRES}) exceeded: count {}", MAX_WIRES + 1)));
}
