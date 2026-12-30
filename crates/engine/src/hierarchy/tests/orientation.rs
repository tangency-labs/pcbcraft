//! Choosing which way a hierarchical label faces when adding or editing it (#2066).

use super::*;
use schematic::PinOrientation::{Down, Left, Right, Up};

/// A project with one child sheet, returned with the child's target.
fn child_sheet() -> (Session, SheetTarget) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, CREATE_CHILD, json!({"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    (s, child)
}

/// The child sheet's labels as authored.
fn labels(s: &Session, child: SheetTarget) -> Vec<Label> {
    s.project().unwrap().for_sheet(child).unwrap().labels.to_vec()
}

/// The `orientation` that project inspection reports for each child label, in order.
fn inspected(s: &Session) -> Vec<Value> {
    s.inspect()["project"]["sheets"][1]["schematic"]["hierarchical_labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| label["orientation"].clone())
        .collect()
}

/// The child sheet's saved `labels` records.
fn saved_labels(s: &Session, child: SheetTarget) -> Vec<Value> {
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let sheet: Value = serde_json::from_slice(&docs[&format!("sheets/{}.json", child.id())]).unwrap();
    sheet["labels"].as_array().unwrap().clone()
}

/// Without `orientation`, output and tri-state labels face right and others left, nothing extra
/// is saved, and inspection reports the facing.
#[test]
fn omitted_orientation_keeps_the_direction_default() {
    let (mut s, child) = child_sheet();
    for (index, direction) in ["input", "output", "bidirectional", "tri_state", "passive"].into_iter().enumerate() {
        let y = i64::try_from(index).unwrap() * 2 * schematic::GRID_NM;
        apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":format!("L{index}"),"direction":direction,"x_nm":0,"y_nm":y}));
    }
    let labels = labels(&s, child);
    assert!(labels.iter().all(|label| label.orientation.is_none()));
    assert_eq!(labels.iter().map(Label::orientation).collect::<Vec<_>>(), [Left, Right, Left, Right, Left]);
    assert_eq!(inspected(&s), [json!("left"), json!("right"), json!("left"), json!("right"), json!("left")]);
    assert!(saved_labels(&s, child).iter().all(|label| label.get("orientation").is_none()));
}

/// Each facing can be chosen on add; choosing the direction's own default stores nothing.
#[test]
fn add_places_the_label_facing_the_requested_way() {
    let (mut s, child) = child_sheet();
    let cases = [("output", "left", Left), ("input", "right", Right), ("input", "up", Up), ("output", "down", Down), ("input", "left", Left)];
    for (index, (direction, orientation, _)) in cases.iter().enumerate() {
        let y = i64::try_from(index).unwrap() * 2 * schematic::GRID_NM;
        apply(
            &mut s,
            ADD_LABEL,
            json!({"sheet":child.id(),"name":format!("L{index}"),"direction":direction,"x_nm":0,"y_nm":y,"orientation":orientation}),
        );
    }
    let labels = labels(&s, child);
    assert_eq!(labels.iter().map(Label::orientation).collect::<Vec<_>>(), cases.map(|(_, _, facing)| facing));
    assert_eq!(labels[4].orientation, None, "the input default is not stored");
    assert_eq!(inspected(&s), cases.map(|(_, orientation, _)| json!(orientation)));
    let saved = saved_labels(&s, child);
    assert_eq!(saved[0]["orientation"], json!("left"));
    assert!(saved[4].get("orientation").is_none());

    // Saving again without a change gives identical documents.
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = persistence::decode_documents(&docs).unwrap();
    assert_eq!(persistence::encode_documents(reopened).unwrap(), docs);
}

/// Edit changes the facing, keeps it when `orientation` is omitted and Undo restores each step.
#[test]
fn edit_changes_or_keeps_the_facing_and_undo_restores_it() {
    let (mut s, child) = child_sheet();
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SENSE","direction":"output","x_nm":0,"y_nm":0}));
    let id = format!("label-{}", labels(&s, child)[0].id);
    let edit = |orientation: Option<&str>, name: &str| {
        let mut params = json!({"sheet":child.id(),"id":id,"name":name,"direction":"output","x_nm":0,"y_nm":0});
        if let Some(orientation) = orientation {
            params["orientation"] = json!(orientation);
        }
        params
    };
    let mut history = vec![labels(&s, child)[0].orientation()];
    for (orientation, expected) in [("left", Left), ("up", Up), ("down", Down), ("right", Right)] {
        apply(&mut s, EDIT_LABEL, edit(Some(orientation), "SENSE"));
        assert_eq!(labels(&s, child)[0].orientation(), expected);
        assert_eq!(inspected(&s), [json!(orientation)]);
        history.push(expected);
    }
    // Right is the output default, so it is no longer stored.
    assert_eq!(labels(&s, child)[0].orientation, None);

    apply(&mut s, EDIT_LABEL, edit(Some("up"), "SENSE"));
    history.push(Up);
    apply(&mut s, EDIT_LABEL, edit(None, "RENAMED"));
    assert_eq!(labels(&s, child)[0].name, "RENAMED");
    assert_eq!(labels(&s, child)[0].orientation, Some(Up), "omitted orientation keeps the facing");
    assert_eq!(inspected(&s), [json!("up")]);

    // Requesting the current facing again is not an edit.
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    s.apply(EDIT_LABEL, &{
        let mut params = edit(Some("up"), "RENAMED");
        params["expected_revision"] = json!(revision);
        params
    })
    .unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(labels(&s, child)[0].name, "SENSE");
    assert_eq!(labels(&s, child)[0].orientation(), Up);
    while let Some(expected) = history.pop() {
        assert_eq!(labels(&s, child)[0].orientation(), expected);
        if !history.is_empty() {
            s.apply("edit.undo", &Value::Null).unwrap();
        }
    }
    assert_eq!(labels(&s, child)[0].orientation, None);
}

/// An unknown facing is refused as invalid parameters and leaves the project and revision alone.
#[test]
fn unknown_orientation_is_refused_without_a_change() {
    let (mut s, child) = child_sheet();
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"DATA","direction":"input","x_nm":0,"y_nm":0}));
    let id = format!("label-{}", labels(&s, child)[0].id);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for (command, mut params) in [
        (ADD_LABEL, json!({"sheet":child.id(),"name":"MORE","direction":"input","x_nm":0,"y_nm":2 * schematic::GRID_NM})),
        (EDIT_LABEL, json!({"sheet":child.id(),"id":id,"name":"DATA","direction":"input","x_nm":0,"y_nm":0})),
    ] {
        for orientation in [json!("north"), json!("Left"), json!(90), json!(true), json!({"left": null})] {
            params["orientation"] = orientation.clone();
            params["expected_revision"] = json!(revision);
            let error = s.apply(command, &params).unwrap_err();
            assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("orientation")), "{command} {orientation}: {error:?}");
            assert_eq!(s.revision(), revision);
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        }
    }
}

/// R turns a facing a quarter turn counterclockwise on screen (right → up → left → down), and
/// four turns come back; X swaps left and right, Y swaps up and down, and a facing along the
/// mirror line stays (#2124).
#[test]
fn turning_and_mirroring_a_facing() {
    use schematic::MirrorAxis::{Horizontal, Vertical};
    assert_eq!([Right, Up, Left, Down].map(turned_orientation), [Up, Left, Down, Right]);
    for facing in [Right, Down, Left, Up] {
        let turned = (0..4).fold(facing, |facing, _| turned_orientation(facing));
        assert_eq!(turned, facing);
    }
    assert_eq!([Right, Down, Left, Up].map(|facing| mirrored_orientation(facing, Horizontal)), [Left, Down, Right, Up]);
    assert_eq!([Right, Down, Left, Up].map(|facing| mirrored_orientation(facing, Vertical)), [Right, Up, Left, Down]);
}

/// A sheet pin mirrors to the opposite edge at the same offset along it: X between the left
/// and right edges, Y between the top and bottom. The other axis leaves it where it is, and
/// the move goes through `schematic.move_sheet_pin` as one undoable edit (#2124).
#[test]
fn a_sheet_pin_mirrors_to_the_opposite_edge() {
    use schematic::MirrorAxis::{Horizontal, Vertical};
    const G: i64 = schematic::GRID_NM;
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0}));
    let label = labels(&s, child)[0].id;
    let pin_at = |s: &Session| {
        let p = s.project().unwrap().for_sheet(parent).unwrap();
        let block = &p.sheet_symbols()[0];
        p.sheet_pins(block).find(|pin| pin.label.id == label).map(|pin| (pin.at, pin.edge)).unwrap()
    };
    let mirrored = |s: &Session, axis| {
        let p = s.project().unwrap().for_sheet(parent).unwrap();
        p.mirrored_sheet_pin(&p.sheet_symbols()[0], label, axis)
    };
    let block = s.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0].id;
    let mv = |s: &mut Session, at: Point| {
        apply(
            s,
            MOVE_SHEET_PIN,
            json!({"sheet":parent.id(),"id":format!("sheet-symbol-{block}"),"pin":format!("label-{label}"),"x_nm":at.x_nm,"y_nm":at.y_nm}),
        );
    };

    assert_eq!(pin_at(&s), (Point { x_nm: 16 * G, y_nm: 4 * G }, PinEdge::Right));
    assert_eq!(mirrored(&s, Vertical), None, "Y leaves a right-edge pin");
    let to = mirrored(&s, Horizontal).unwrap();
    assert_eq!(to, Point { x_nm: 0, y_nm: 4 * G });
    mv(&mut s, to);
    assert_eq!(pin_at(&s), (to, PinEdge::Left));
    assert_eq!(mirrored(&s, Horizontal), Some(Point { x_nm: 16 * G, y_nm: 4 * G }), "X takes it back");

    mv(&mut s, Point { x_nm: 6 * G, y_nm: 0 });
    assert_eq!(pin_at(&s).1, PinEdge::Top);
    assert_eq!(mirrored(&s, Horizontal), None, "X leaves a top-edge pin");
    let to = mirrored(&s, Vertical).unwrap();
    assert_eq!(to, Point { x_nm: 6 * G, y_nm: 10 * G });
    mv(&mut s, to);
    assert_eq!(pin_at(&s), (to, PinEdge::Bottom));
    assert_eq!(mirrored(&s, Vertical), Some(Point { x_nm: 6 * G, y_nm: 0 }));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pin_at(&s), (Point { x_nm: 6 * G, y_nm: 0 }, PinEdge::Top));
}

/// On a sheet symbol off the grid, a mirrored pin keeps its exact offset along the edge, so the
/// same mirror twice restores it, while a move to any other point still snaps to the grid.
#[test]
fn mirroring_a_sheet_pin_twice_restores_it_on_a_sheet_off_the_grid() {
    use schematic::MirrorAxis::Horizontal;
    const G: i64 = schematic::GRID_NM;
    let (mut s, child) = child_sheet();
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0}));
    let label = labels(&s, child)[0].id;
    let mut p = s.project().unwrap().clone();
    Arc::make_mut(&mut p.sheet_mut().subsheets)[0].at = Point { x_nm: 300_000, y_nm: 300_000 };
    let object = format!("sheet-symbol-{}", p.sheet_symbols()[0].id);
    let pin_at = |p: &Project| p.sheet_pins(&p.sheet_symbols()[0]).find(|pin| pin.label.id == label).map(|pin| (pin.at, pin.edge)).unwrap();
    let start = pin_at(&p);
    assert_eq!(start.1, PinEdge::Right);
    assert_ne!(start.0.y_nm.rem_euclid(G), 0);
    let flip = |p: &Project| {
        let to = p.mirrored_sheet_pin(&p.sheet_symbols()[0], label, Horizontal).unwrap();
        p.moved_sheet_pin(&object, &format!("label-{label}"), to).unwrap()
    };
    let once = flip(&p);
    assert_eq!(pin_at(&once), (Point { x_nm: 300_000, y_nm: start.0.y_nm }, PinEdge::Left));
    assert_eq!(pin_at(&flip(&once)), start);
    let moved = p.moved_sheet_pin(&object, &format!("label-{label}"), Point { x_nm: start.0.x_nm, y_nm: start.0.y_nm + G }).unwrap();
    assert_eq!(pin_at(&moved).0.y_nm.rem_euclid(G), 0);
}
