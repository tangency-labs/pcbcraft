//! Pins of a placed or moved part that land on the pins of another part.
use super::*;
use crate::{CommandError, ROTATE_SYMBOL, schematic::Terminal};

/// Place a resistor with its center at `at`. Its pins lie 4 units to the left and right.
fn resistor(s: &mut Session, at: Point, touching: Option<&str>) -> Result<(), CommandError> {
    let mut params = json!({"definition":"resistor","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()});
    if let Some(touching) = touching {
        params["touching_pins"] = json!(touching);
    }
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

fn move_to(s: &mut Session, index: usize, at: Point, touching: &str) -> Result<(), CommandError> {
    let id = s.project().unwrap().symbols()[index].id();
    s.apply(MOVE_SYMBOL, &json!({"symbol":id,"x_nm":at.x_nm,"y_nm":at.y_nm,"touching_pins":touching,"expected_revision":s.revision()})).map(|_| ())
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
        resistor(&mut s, first, None).unwrap();
        let before = s.snapshot().unwrap();
        let second = if first == p(0, 0) { p(8, 0) } else { p(0, 0) };
        resistor(&mut s, second, None).unwrap();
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
    resistor(&mut s, p(0, 0), None).unwrap();
    resistor(&mut s, p(20, 10), None).unwrap();
    for auto_heal in [true, false] {
        run(&mut s, MOVE_SYMBOL, json!({"symbol":s.project().unwrap().symbols()[1].id(),"x_nm":p(8,0).x_nm,"y_nm":0,"auto_heal":auto_heal}));
        assert!(joined(&s, pin(&s, 0, 2), pin(&s, 1, 1)));
        move_to(&mut s, 1, p(20, 10), "join").unwrap();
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
        resistor(&mut s, at, None).unwrap();
    }
    draw(&mut s, p(4, 0), p(4, -6));
    let wired = pin(&s, 0, 2);
    move_to(&mut s, 1, p(8, 0), "join").unwrap();
    assert!(joined(&s, wired, pin(&s, 1, 1)), "a bare pin joins a wired one");
    s.apply("edit.undo", &Value::Null).unwrap();
    move_to(&mut s, 0, p(12, 10), "join").unwrap();
    assert!(joined(&s, wired, pin(&s, 1, 1)), "a wired pin takes a bare one along");
    s.apply("edit.undo", &Value::Null).unwrap();

    draw(&mut s, p(16, 10), p(16, 16));
    let error = refused(&mut s, |s| move_to(s, 1, p(8, 0), "join"));
    let details = error.details();
    assert_eq!(details["reason"], "touching_pins", "{error}");
    assert_eq!(details["pins"], json!([wired.inspect(), pin(&s, 1, 1).inspect()]));
    assert!(details["nets"].as_array().unwrap().iter().all(Value::is_string), "{details}");
    assert_ne!(details["nets"][0], details["nets"][1]);
    move_to(&mut s, 1, p(8, 0), "merge").unwrap();
    assert!(joined(&s, wired, pin(&s, 1, 1)));
}

/// `separate` leaves the pins apart, and so does everything that does not move one onto the other: opening
/// the project, an edit elsewhere and moving both parts together.
#[test]
fn pins_left_apart_stay_apart() {
    let mut s = session();
    resistor(&mut s, p(0, 0), None).unwrap();
    resistor(&mut s, p(8, 0), Some("separate")).unwrap();
    let apart = |s: &Session| assert!(s.project().unwrap().connectivity().nets.is_empty());
    apart(&s);
    let documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(persistence::decode_documents(&documents).unwrap());
    apart(&s);
    let ids: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    run(&mut s, MOVE_ITEMS, json!({"items":{"symbols":ids,"wires":[]},"dx_nm":p(4,0).x_nm,"dy_nm":0}));
    apart(&s);
    resistor(&mut s, p(40, 0), None).unwrap();
    apart(&s);
}

/// Unconnected pins on top of each other leave open which one is meant, and a no-connect marker says that
/// nothing is; neither edit is made.
#[test]
fn stacks_and_no_connect_markers_refuse_a_join() {
    let mut s = session();
    resistor(&mut s, p(0, 0), None).unwrap();
    resistor(&mut s, p(8, 0), Some("separate")).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":p(4,20).x_nm,"y_nm":p(4,20).y_nm,"rotation":90,"expected_revision":s.revision()}))
        .unwrap();
    for at in [p(4, 4), p(4, -4)] {
        assert!(refused(&mut s, |s| move_to(s, 2, at, "join")).to_string().contains("coincident"));
    }
    run(&mut s, crate::CONNECT_PINS, json!({"from":pin(&s,0,2).inspect(),"to":pin(&s,1,1).inspect()}));
    move_to(&mut s, 2, p(4, 4), "join").unwrap();
    assert_eq!(s.project().unwrap().connectivity().nets.len(), 1);
    assert_eq!(s.project().unwrap().connectivity().nets[0].len(), 3);

    let mut s = session();
    resistor(&mut s, p(0, 0), None).unwrap();
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, crate::no_connect::SET, json!({"target":{"part":part,"terminal":"2"},"marked":true}));
    assert!(refused(&mut s, |s| resistor(s, p(8, 0), None)).to_string().contains("no-connect"));
    resistor(&mut s, p(8, 0), Some("separate")).unwrap();
}

/// A part dropped onto a wire that ends on two other parts' pins takes the wire's place, so that it is
/// connected at both ends and not shorted.
#[test]
fn a_part_in_place_of_a_wire_connects_to_the_pins_at_its_ends() {
    let mut s = session();
    resistor(&mut s, p(0, 0), None).unwrap();
    resistor(&mut s, p(16, 0), None).unwrap();
    run(&mut s, DRAW_WIRE, json!({"from":pin(&s,0,2).inspect(),"to":pin(&s,1,1).inspect(),"bends":[]}));
    resistor(&mut s, p(8, 0), None).unwrap();
    assert!(joined(&s, pin(&s, 0, 2), pin(&s, 2, 1)));
    assert!(joined(&s, pin(&s, 2, 2), pin(&s, 1, 1)));
    assert!(!joined(&s, pin(&s, 2, 1), pin(&s, 2, 2)));
}

/// Turning a part in place connects a pin that comes to lie on another one.
#[test]
fn a_turned_part_connects() {
    let mut s = session();
    resistor(&mut s, p(0, 0), None).unwrap();
    resistor(&mut s, p(4, 4), None).unwrap();
    assert!(s.project().unwrap().connectivity().nets.is_empty());
    run(&mut s, ROTATE_SYMBOL, json!({"symbol":s.project().unwrap().symbols()[1].id()}));
    let nets = &s.project().unwrap().connectivity().nets;
    assert_eq!(nets.len(), 1);
    assert!(nets[0].contains(&pin(&s, 0, 2)));
}
