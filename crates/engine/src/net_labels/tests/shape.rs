//! Global label shapes: commands, Undo, inspection and storage.
use super::*;

/// The label's current shape, read back from the project.
fn shape_of(s: &Session, id: &str) -> Option<Shape> {
    s.project().unwrap().net_labels().iter().find(|label| label.object_id() == id).unwrap().shape
}

/// Place a global label with a shape, change and clear it, and check each step is one undo
/// step. An edit that leaves `shape` out keeps it; turning the label local drops it.
#[test]
fn a_global_label_shape_is_placed_edited_and_undone_through_commands() {
    let mut s = session();
    apply(&mut s, ADD, json!({"name":"SIG","style":"global","shape":"input","x_nm":0,"y_nm":0}));
    let id = s.project().unwrap().net_labels()[0].object_id();
    assert_eq!(shape_of(&s, &id), Some(Shape::Input));
    let listed = s.project().unwrap().net_labels()[0].inspect();
    assert_eq!(listed["shape"], "input");

    let edit = |shape: Option<Value>| {
        let mut params = json!({"id":id,"name":"SIG","style":"global","x_nm":0,"y_nm":0});
        if let Some(shape) = shape {
            params["shape"] = shape;
        }
        params
    };
    apply(&mut s, SET, edit(Some(json!("tri_state"))));
    assert_eq!(shape_of(&s, &id), Some(Shape::TriState));
    apply(&mut s, SET, json!({"id":id,"name":"RENAMED","style":"global","x_nm":0,"y_nm":0}));
    assert_eq!(shape_of(&s, &id), Some(Shape::TriState), "an edit without shape keeps it");
    s.apply("edit.undo", &Value::Null).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(shape_of(&s, &id), Some(Shape::Input));
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(shape_of(&s, &id), Some(Shape::TriState));

    apply(&mut s, SET, edit(Some(Value::Null)));
    assert_eq!(shape_of(&s, &id), None);
    assert!(s.project().unwrap().net_labels()[0].inspect().get("shape").is_none());
    apply(&mut s, SET, edit(Some(json!("passive"))));
    apply(&mut s, SET, json!({"id":id,"name":"SIG","style":"local","x_nm":0,"y_nm":0}));
    assert_eq!(shape_of(&s, &id), None, "a label that becomes local loses its shape");
}

/// A shape on a local or bus label, or an unknown spelling, is refused and changes nothing.
#[test]
fn a_shape_is_refused_off_global_labels_and_for_unknown_spellings() {
    let mut s = session();
    let revision = s.revision();
    for params in [
        json!({"name":"SIG","style":"local","shape":"input","x_nm":0,"y_nm":0}),
        json!({"name":"D[0..3]","style":"bus","shape":"output","x_nm":0,"y_nm":0}),
        json!({"name":"SIG","style":"global","shape":"diamond","x_nm":0,"y_nm":0}),
        json!({"name":"SIG","style":"global","shape":{"input":null},"x_nm":0,"y_nm":0}),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(s.revision());
        assert!(s.apply(ADD, &params).is_err(), "{params}");
    }
    assert_eq!(s.revision(), revision);
    assert!(s.project().unwrap().net_labels().is_empty());
}

/// A shape is an optional member of a label record. Setting and clearing it gives back the
/// exact sheet bytes, the shape survives save and reopen, and stored null, unknown or
/// non-global shapes are refused.
#[test]
fn a_shape_is_an_optional_stored_member_that_round_trips() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", main.id());
    apply(&mut s, ADD, json!({"name":"SIG","style":"global","x_nm":0,"y_nm":0}));
    let id = s.project().unwrap().net_labels()[0].object_id();
    let plain = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&plain[&path]).contains("\"shape\""));

    apply(&mut s, SET, json!({"id":id,"name":"SIG","style":"global","shape":"bidirectional","x_nm":0,"y_nm":0}));
    let shaped = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let sheet: Value = serde_json::from_slice(&shaped[&path]).unwrap();
    let plain_sheet: Value = serde_json::from_slice(&plain[&path]).unwrap();
    assert_eq!(sheet["format"], plain_sheet["format"], "a shape never selects the sheet format");
    assert_eq!(sheet["net_labels"][0]["shape"], "bidirectional");
    let reopened = persistence::decode_documents(&shaped).unwrap();
    assert_eq!(reopened.net_labels()[0].shape, Some(Shape::Bidirectional));
    assert_eq!(persistence::encode_documents(reopened).unwrap(), shaped);

    for (shape, style) in [(Value::Null, "global"), (json!("diamond"), "global"), (json!({"input":null}), "global"), (json!("input"), "local")] {
        let mut broken = sheet.clone();
        broken["net_labels"][0]["shape"] = shape.clone();
        broken["net_labels"][0]["style"] = json!(style);
        let mut documents = shaped.clone();
        documents.insert(path.clone(), serde_json::to_vec(&broken).unwrap());
        assert!(persistence::decode_documents(&documents).is_err(), "{shape} on a {style} label");
    }

    apply(&mut s, SET, json!({"id":id,"name":"SIG","style":"global","shape":null,"x_nm":0,"y_nm":0}));
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), plain, "clearing the shape restores the plain bytes");
}
