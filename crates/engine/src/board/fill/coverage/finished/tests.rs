use crate::{
    ADD_DRAWING, ADD_TRACKS, Session,
    board::{
        arc::SET_ARCS,
        reference_check::CHECK,
        setup::LayerPurpose,
        track::tests::view,
        zones::{ADD_ZONE, Connection, Options},
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Author the board and net through the same revision-checked commands used by the check.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error:?}"));
}

/// A matching-net arc in the retained middle cannot affect either proved gap. Moving the
/// zone edge into the arc's envelope must still refuse the potentially affected gap.
#[test]
fn circular_contributor_between_residual_gaps() {
    let mut session = crate::board::track::tests::routed_fixture();
    let [front, back] = crate::board::track::tests::copper_layers(&session)[..] else { panic!("expected two layers") };
    let project = session.project().unwrap();
    let component = project.symbols()[0].component;
    let net = project.net_registry.records.iter().find(|record| record.anchors().any(|anchor| anchor.object == component)).unwrap().id;
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    let board = view(&session).target.board;
    let outline = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let rect = |x0, y0, x1, y1| [p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)];
    edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"closed":true,"points":rect(-2_000_000,-2_000_000,20_000_000,20_000_000)}));
    edit(
        &mut session,
        ADD_TRACKS,
        json!({"board":board,"layer":front,"width_nm":250_000,"points":[p(6_000_000,10_000_000),p(12_000_000,10_000_000)]}),
    );
    let track = view(&session).tracks()[0].id;
    edit(
        &mut session,
        ADD_ZONE,
        json!({"board":board,"layer":back,"target":target,"points":rect(7_000_000,9_000_000,11_000_000,10_500_000),
            "options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    let zone = view(&session).zones()[0].id;
    edit(
        &mut session,
        "pcb.add_via",
        json!({"board":board,"at":p(9_000_000,11_000_000),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    let run = |session: &mut Session| {
        let fill = session.execute("pcb.refill_zones", &json!({"board":board})).unwrap();
        assert_eq!(fill["zone_fill"]["result"]["state"], "ready", "{fill:#}");
        let params = json!({"board":board,"track":track,"expected_revision":session.revision(),"method":"finished_material",
            "references":{"below":{"layer":back,"net":net}}});
        session.execute(CHECK, &params).unwrap()["reference_copper"]["references"][0].clone()
    };
    let baseline = run(&mut session);
    assert_eq!(baseline["status"], "evaluated", "{baseline:#}");
    assert_eq!(baseline["geometry"]["state"], "uncovered", "{baseline:#}");
    let findings = baseline["geometry"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{baseline:#}");
    assert!(findings.iter().all(|finding| finding["kind"] == "missing_expected"));
    assert!(findings.iter().any(|finding| finding["bounds_nm"][2].as_f64().unwrap() <= 7_000_001.));
    assert!(findings.iter().any(|finding| finding["bounds_nm"][0].as_f64().unwrap() >= 10_999_999.));

    let arc = json!({"id":Uuid::from_u128(0x0f17),"layer":back,"width_nm":200_000,"direction":"counterclockwise",
        "center":p(9_000_000,10_000_000),"start":p(9_000_000,11_000_000),"end":p(10_000_000,10_000_000)});
    edit(&mut session, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    assert_eq!(run(&mut session), baseline, "The supported middle separates the arc from both gap witnesses.");

    edit(&mut session, SET_ARCS, json!({"board":board,"arcs":[]}));
    edit(&mut session, "pcb.set_zone", json!({"board":board,"zone":zone,"points":rect(7_000_000,9_000_000,9_800_000,10_500_000)}));
    edit(&mut session, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    let required = run(&mut session);
    assert_eq!(required["status"], "unavailable", "{required:#}");
    assert!(required["reason"].as_str().unwrap().contains("circular routed copper"), "{required:#}");
}
