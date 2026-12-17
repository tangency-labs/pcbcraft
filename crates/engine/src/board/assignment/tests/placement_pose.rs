use super::*;
use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
use crate::{DELETE_FOOTPRINTS, persistence::encode_documents};

/// An unplaced assigned resistor whose two pads carry different nets, its component address,
/// each pad's offset from the footprint origin at rotation zero on the front, and the free end
/// of a track on the second pad's net, routed from another placed footprint's pad on that net.
struct Unplaced {
    session: Session,
    component: String,
    first: Point,
    second: Point,
    track_end: Point,
}

/// Remove one placement whose nets both reach other parts from the routed fixture, keeping
/// its assignment, and route a stub from a neighbor's pad on the removed part's second net
/// into free board space.
fn unplaced() -> Unplaced {
    let mut session = routed_fixture();
    let (first, second, id, component, stub) = {
        let board = view(&session);
        let footprints: Vec<_> = board.footprints().collect();
        let (victim, stub) = footprints
            .iter()
            .filter(|f| f.pads.len() == 2 && f.pads[0].net.is_some() && f.pads[1].net.is_some() && f.pads[0].net != f.pads[1].net)
            .find_map(|victim| {
                // Both nets must be shared with another part, so neither is an unconnected pin.
                let shared = |net: &Option<String>| {
                    footprints.iter().filter(|other| other.id != victim.id).flat_map(|other| &other.pads).find(|pad| &pad.net == net)
                };
                shared(&victim.pads[0].net)?;
                Some((victim, shared(&victim.pads[1].net)?.center))
            })
            .unwrap();
        let offset =
            |pad: &crate::board::view::PadView| Point { x_nm: pad.center.x_nm - victim.position.x_nm, y_nm: pad.center.y_nm - victim.position.y_nm };
        (offset(&victim.pads[0]), offset(&victim.pads[1]), victim.id.clone(), victim.component.clone(), stub)
    };
    session.apply(DELETE_FOOTPRINTS, &json!({"footprints":[id],"expected_revision":session.revision()})).unwrap();
    let track_end = Point { x_nm: stub.x_nm, y_nm: stub.y_nm + 10_000_000 };
    let front = copper_layers(&session)[0];
    route(&mut session, front, &[stub, track_end]).unwrap();
    Unplaced { session, component, first, second, track_end }
}

/// A placement whose pad lands on another net's track is refused with the move rule's
/// message naming the joined nets (the fixture's two nets are ACCEPTED and an unnamed one),
/// and leaves the project and history untouched, for single and group placement. The same
/// pose on the back side reaches no front copper and is accepted.
#[test]
fn placement_refuses_a_short_that_a_move_would_refuse() {
    let Unplaced { mut session, component, first, track_end, .. } = unplaced();
    let at = Point { x_nm: track_end.x_nm - first.x_nm, y_nm: track_end.y_nm - first.y_nm };
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let mut single = json!({"component":component,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision});
    let refusal = session.apply(PLACE_ASSIGNED_FOOTPRINT, &single).unwrap_err();
    assert_eq!(refusal.details()["nets"].as_array().unwrap().len(), 2);
    let error = refusal.to_string();
    assert!(error.contains("would connect nets") && error.contains("ACCEPTED"), "{error}");
    let group = json!({"components":[component],"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision});
    let error = session.apply(PLACE_ASSIGNED_FOOTPRINTS, &group).unwrap_err().to_string();
    assert!(error.contains("would connect nets") && error.contains("ACCEPTED"), "{error}");
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    single["side"] = json!("back");
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &single).unwrap();
    assert_eq!(session.revision(), revision + 1, "back-side pads do not touch the front track");
}

/// Placement takes its final rotation and side in one undoable edit; the pads land rotated
/// about the origin and undo removes the placement exactly.
#[test]
fn placement_with_rotation_and_side_lands_in_its_final_pose() {
    let Unplaced { mut session, component, first, second, track_end } = unplaced();
    let at = Point { x_nm: track_end.x_nm, y_nm: track_end.y_nm + 10_000_000 };
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    for (key, value) in [("rotation", json!(360)), ("rotation", json!(-90)), ("side", json!("top"))] {
        let mut params = json!({"component":component,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision});
        params[key] = value;
        assert!(session.apply(PLACE_ASSIGNED_FOOTPRINT, &params).is_err(), "{key}");
        assert_eq!(session.revision(), revision);
    }
    let params = json!({"component":component,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":90,"side":"back","expected_revision":revision});
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &params).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let placed = session.project().unwrap().board.footprints.last().unwrap().clone();
    assert_eq!((placed.x_nm, placed.y_nm, placed.rotation, placed.bottom), (at.x_nm, at.y_nm, 90, true));
    let board = view(&session);
    let footprint = board.footprints().find(|f| f.component == component).unwrap();
    assert_eq!(footprint.rotation, 90);
    // The pads were spread along X at rotation zero; a quarter turn spreads them along Y.
    let (spread, pads) = (second.x_nm - first.x_nm, &footprint.pads);
    assert_ne!(spread, 0);
    assert_eq!(second.y_nm, first.y_nm);
    assert!((pads[1].center.x_nm - pads[0].center.x_nm).abs() <= 1, "{pads:?}");
    assert!(((pads[1].center.y_nm - pads[0].center.y_nm).abs() - spread.abs()).abs() <= 1, "{pads:?}");

    session.apply("edit.undo", &json!({})).unwrap();
    assert_restored(&encode_documents(session.snapshot().unwrap()).unwrap(), &before);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().board.footprints.last().unwrap().rotation, 90);
}

/// Undo restores the earlier snapshot exactly except that it raises `numeric_id_high_water`, so
/// numeric IDs the undone edit allocated are never reused. Compare every document byte for byte
/// and `project.json` without that field.
fn assert_restored(after: &std::collections::BTreeMap<String, Vec<u8>>, before: &std::collections::BTreeMap<String, Vec<u8>>) {
    assert_eq!(after.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>());
    for (path, bytes) in after {
        if path == "project.json" {
            let strip = |bytes: &[u8]| {
                let mut value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                value.as_object_mut().unwrap().remove("numeric_id_high_water");
                value
            };
            assert_eq!(strip(bytes), strip(&before[path]), "{path}");
        } else {
            assert!(bytes == &before[path], "{path} differs after Undo");
        }
    }
}
