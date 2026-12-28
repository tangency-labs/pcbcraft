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
