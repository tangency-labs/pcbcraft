//! Synthetic current targets on routed layer changes away from the fixture pads.

use super::*;

fn station(x_mm: i64) -> Point {
    Point { x_nm: x_mm * 1_000_000, y_nm: -15_000_000 }
}

fn place(session: &mut Session, net: Uuid, x: i64, drill: i64) -> Uuid {
    let address = net_target(session, net)["address"].clone();
    let target = json!({"kind":"persistent","project":address["project"],"scope":address["scope"],"net":net});
    session
        .apply(
            crate::ADD_VIA,
            &json!({
                "at":station(x),"target":target,"via_diameter_nm":drill+400_000,"via_drill_nm":drill,"expected_revision":session.revision()
            }),
        )
        .unwrap();
    view(session).vias().iter().find(|via| via.at == station(x)).unwrap().id
}

fn link(session: &mut Session, layer: Uuid, start: i64, end: i64) {
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer":layer,"points":[station(start),station(end)],"width_nm":1_400_000,"expected_revision":session.revision()
            }),
        )
        .unwrap();
}

#[test]
fn only_vias_parallel_on_both_sides_clear_the_shortfall() {
    let mut session = routed_fixture();
    set_thickness(&mut session);
    let net = net_of(&session, routed_pad(&session).net_membership.unwrap());
    let layers = copper_layers(&session);
    let power = class(&mut session, "Feed");
    bind(&mut session, net, &[power]);
    let target = class_target(&session, power);
    set_intent(&mut session, target, inputs("2", "10"));
    let a = place(&mut session, net, -20, 300_000);
    let b = place(&mut session, net, -12, 300_000);
    link(&mut session, layers[0], -20, -12);
    let one_side = necks(&mut session);
    assert_eq!(row(&one_side, net)["via_transitions_checked"], 0);
    link(&mut session, layers[1], -20, -18);
    link(&mut session, layers[1], -14, -12);
    let separate = necks(&mut session);
    assert_eq!(row(&separate, net)["status"], "necks");
    assert_eq!(separate["totals"]["via_shortfalls"], 2);
    let findings = separate["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    for id in [a, b] {
        let finding = findings.iter().find(|f| f["items"] == json!([id])).unwrap();
        assert_eq!(finding["kind"], "via_count");
        let detail = &finding["detail"];
        assert_eq!(detail["net"], json!(net));
        assert_eq!(detail["source"], json!({"net_classes":[power]}));
        assert_eq!(detail["from_layer"], json!(layers[0]));
        assert_eq!(detail["to_layer"], json!(layers[1]));
        assert_eq!(detail["actual_vias"], 1);
        assert_eq!(detail["required_vias"], 2);
        assert_eq!(detail["additional_drill_nm"], 300_000);
        assert_eq!(detail["required_current_a"], 2.0);
    }
    link(&mut session, layers[1], -18, -14);
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let together = necks(&mut session);
    assert_eq!(together["findings"], json!([]));
    assert_eq!(row(&together, net)["status"], "ok");
    assert_eq!(together["totals"]["via_transitions_checked"], 1);
    let transition = &together["via_transitions"][0];
    assert_eq!(transition["status"], "within");
    assert_eq!(transition["items"], json!([a.min(b), a.max(b)]));
    assert_eq!(transition["detail"]["actual_vias"], 2);
    assert_eq!(transition["detail"]["required_vias"], 2);
    assert_eq!(session.revision(), revision);
    assert_eq!(before, crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    session.open_snapshot(crate::persistence::decode_documents(&before).unwrap());
    assert_eq!(necks(&mut session), together);
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("1", "10"));
    let overridden = necks(&mut session);
    let detail = &overridden["via_transitions"][0]["detail"];
    assert_eq!(detail["required_vias"], 1);
    assert_eq!(detail["source"], json!({"net":net}));
}

#[test]
fn unloaded_inner_stub_does_not_split_a_through_barrel_but_a_branch_does() {
    let mut session = crate::board::ratsnest::tests::fixture();
    session
        .apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let layers = crate::board::track::copper_stack(session.project().unwrap());
    let net = net_of(&session, routed_pad(&session).net_membership.unwrap());
    let target = net_target(&session, net);
    set_intent(&mut session, target, inputs("2", "10"));
    place(&mut session, net, -20, 300_000);
    for i in [0, 1, 3] {
        link(&mut session, layers[i], -20, -16);
    }
    let report = necks(&mut session);
    assert_eq!(report["totals"]["via_transitions_checked"], 1);
    let detail = &report["via_transitions"][0]["detail"];
    assert_eq!(detail["from_layer"], json!(layers[0]));
    assert_eq!(detail["to_layer"], json!(layers[3]));
    place(&mut session, net, -12, 300_000);
    link(&mut session, layers[1], -16, -12);
    link(&mut session, layers[2], -12, -10);
    let branched = necks(&mut session);
    assert_eq!(branched["totals"]["via_transitions_checked"], 3);
    assert_eq!(branched["totals"]["via_shortfalls"], 3);
}
