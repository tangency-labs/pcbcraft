//! Intent-based placement next to a pad, on command-built boards.
use super::*;
use crate::{
    CONNECT_PINS, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        track::tests::view,
    },
};

/// A board with a 1206 part standing in for an IC (`anchor`), a 0402 capacitor (`cap`) whose
/// pin 2 shares the anchor's pin 2 net, and a spare 0402 part (`other`), placed far apart.
fn fixture() -> (Session, String, String, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..3 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let mut footprints = Vec::new();
    for ((_, component), (definition, x)) in symbols.iter().zip([("resistor-1206", 0), ("capacitor-0402", 30_000_000), ("resistor-0402", 60_000_000)])
    {
        let definition = basic_components(definition).unwrap();
        let component = format!("component-{component}");
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        footprints.push(view(&session).footprints().find(|footprint| footprint.component == component).unwrap().id);
    }
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0].0,"terminal":"2"},"to":{"symbol":symbols[1].0,"terminal":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let [anchor, cap, other] = footprints.try_into().unwrap();
    (session, anchor, cap, other)
}

/// The pad of `footprint` with the largest X: the anchor pad on its right-hand end.
fn right_pad(session: &Session, footprint: &str) -> (String, Point) {
    let pad = view(session).footprint(footprint).unwrap().pads.into_iter().max_by_key(|pad| pad.center.x_nm).unwrap();
    (pad.number, pad.center)
}

fn courtyard(session: &Session, footprint: &str) -> [i64; 4] {
    courtyard_bounds(&view(session).footprint(footprint).unwrap()).unwrap()
}

fn place(session: &mut Session, params: Value) -> Result<Value, CommandError> {
    let mut params = params;
    params["expected_revision"] = json!(session.revision());
    session.execute(PLACE_NEAR_PAD, &params)
}

/// A capacitor placed to the right of the anchor's pad 2 keeps exactly the requested
/// courtyard gap, lines its pad on the shared net up with the anchor pad, reports where it went
/// and is undone in one step.
#[test]
fn a_capacitor_lands_beside_the_supply_pad_with_the_requested_gap_and_undoes_in_one_step() {
    let (mut session, anchor, cap, _) = fixture();
    let (pad, center) = right_pad(&session, &anchor);
    let before = session.revision();
    let original = view(&session).footprint(&cap).unwrap().position;
    let reply =
        place(&mut session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right","gap_nm":200_000,"rotation":90}))
            .unwrap();
    assert_eq!(session.revision(), before + 1);
    assert_eq!(reply["placement"]["direction"], "right");
    assert_eq!(reply["placement"]["aligned_pad"], "2");
    assert_eq!(courtyard(&session, &cap)[0], courtyard(&session, &anchor)[2] + 200_000);
    let placed = view(&session).footprint(&cap).unwrap();
    assert_eq!(placed.rotation, 90);
    assert_eq!(reply["placement"]["x_nm"], placed.position.x_nm);
    let aligned = placed.pads.iter().find(|candidate| candidate.number == "2").unwrap();
    assert_eq!(aligned.center.y_nm, center.y_nm);
    assert_eq!(aligned.net, view(&session).footprint(&anchor).unwrap().pads.into_iter().find(|p| p.number == pad).unwrap().net);
    assert!(view(&session).placement_conflicts(&cap).is_empty());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&session).footprint(&cap).unwrap().position, original);
    assert_eq!(view(&session).footprint(&cap).unwrap().rotation, 0);
}

/// A spot taken by another courtyard is refused with the blocker named, leaving the revision
/// unchanged; `auto` then takes the nearest free direction instead.
#[test]
fn a_blocked_spot_is_refused_and_auto_picks_a_free_side() {
    let (mut session, anchor, cap, other) = fixture();
    let (pad, _) = right_pad(&session, &anchor);
    let request = json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":pad,"direction":"right"});
    // Find the right-hand spot, take it back, and park the spare part there.
    let spot = place(&mut session, request.clone()).unwrap()["placement"].clone();
    session.apply("edit.undo", &json!({})).unwrap();
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":other,"x_nm":spot["x_nm"],"y_nm":spot["y_nm"],"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.revision();
    let error = place(&mut session, request.clone()).unwrap_err();
    assert!(
        matches!(&error, CommandError::Unavailable(message) if message.contains("right: courtyard overlaps") && message.contains(&other)),
        "{error:?}"
    );
    assert_eq!(session.revision(), before);

    let mut auto = request;
    auto["direction"] = json!("auto");
    let reply = place(&mut session, auto).unwrap();
    assert_ne!(reply["placement"]["direction"], "right");
    assert_eq!(session.revision(), before + 1);
    assert!(view(&session).placement_conflicts(&cap).is_empty());
}

/// An unknown pad and self-anchoring are refused before anything moves.
#[test]
fn bad_anchors_are_refused() {
    let (mut session, anchor, cap, _) = fixture();
    let before = session.revision();
    let missing = place(&mut session, json!({"footprint":cap,"anchor_footprint":anchor,"anchor_pad":"9"})).unwrap_err();
    assert!(matches!(missing, CommandError::NotFound(message) if message.contains("has no pad 9")));
    let own = place(&mut session, json!({"footprint":cap,"anchor_footprint":cap,"anchor_pad":"1"})).unwrap_err();
    assert!(matches!(own, CommandError::InvalidParams(_)));
    assert_eq!(session.revision(), before);
}
