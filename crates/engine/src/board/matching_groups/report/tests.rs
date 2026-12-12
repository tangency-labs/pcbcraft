//! Matching-group evaluation through the shared command path. Every net, footprint, track and
//! group enters through the ordinary commands.

use super::{REPORT, evaluate};
use crate::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        matching_groups::{CREATE, MatchingGroup, Member, Tolerance},
        power::resolve_net_membership,
        route_length::NetLength,
        track::tests::{copper_layers, view},
        update::INITIALIZE_BASELINE,
    },
    error_codes::ErrorCode,
    net_labels,
    nets::{ClassTarget, State},
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// One two-pad net of the fixture: its persistent UUID and its two pad centers, left first.
struct PadNet {
    net: Uuid,
    ends: [Point; 2],
}

/// Four placed resistors on a two-layer board with two two-pad nets, the first joining the
/// left pair of footprints and the second the right pair. Returns the session and the nets in
/// that order.
fn two_nets() -> (Session, Vec<PadNet>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (index, (_, component)) in symbols.iter().enumerate() {
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":index as i64 * 8_000_000,"y_nm":2_000_000,
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for pair in [[0, 1], [2, 3]] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[pair[0]].0,"terminal":"2"},"to":{"symbol":symbols[pair[1]].0,"terminal":"1"},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let mut by_membership: BTreeMap<usize, Vec<Point>> = BTreeMap::new();
    for footprint in view(&session).footprints() {
        for pad in footprint.pads {
            if let Some(membership) = pad.net_membership {
                by_membership.entry(membership).or_default().push(pad.center);
            }
        }
    }
    let project = session.project().unwrap();
    let board_view = view(&session);
    let mut nets: Vec<PadNet> = by_membership
        .into_iter()
        .filter(|(_, pads)| pads.len() == 2)
        .map(|(membership, mut pads)| {
            pads.sort_by_key(|pad| pad.x_nm);
            let net = project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .find(|record| {
                    let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
                    matches!(resolve_net_membership(project, board_view, &target), Ok((resolved, _)) if resolved == membership)
                })
                .expect("the pads belong to an active net")
                .id;
            PadNet { net, ends: [pads[0], pads[1]] }
        })
        .collect();
    nets.sort_by_key(|net| net.ends[0].x_nm);
    assert_eq!(nets.len(), 2, "the fixture has two two-pad nets");
    (session, nets)
}

/// Route a net on front copper: up from the left pad by `rise`, across, and down to the right
/// pad. Returns the routed length, which is what the path measurement reports.
fn route(session: &mut Session, net: &PadNet, rise: i64) -> i64 {
    let layer = copper_layers(session)[0];
    let [a, b] = net.ends;
    let top = a.y_nm.min(b.y_nm) - rise;
    let points = [a, Point { x_nm: a.x_nm, y_nm: top }, Point { x_nm: b.x_nm, y_nm: top }, b];
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    (a.y_nm - top) + (b.x_nm - a.x_nm) + (b.y_nm - top)
}

/// Create a group through the shared command and return its UUID.
fn create(session: &mut Session, nets: &[Uuid], reference: Option<Uuid>, tolerance: Value) -> Uuid {
    let reply = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"RGMII RX",
            "members":nets.iter().map(|net| json!({"kind":"net","net":net})).collect::<Vec<_>>(),
            "reference":reference.map(|net| json!({"kind":"net","net":net})),"tolerance":tolerance}),
        )
        .unwrap();
    serde_json::from_value(reply["matching_group"]["id"].clone()).unwrap()
}

/// The report's member row for one net.
fn row(group: &Value, net: Uuid) -> &Value {
    group["members"].as_array().unwrap().iter().find(|row| row["member"]["net"] == json!(net)).expect("every member is reported")
}

/// Two routed nets within an absolute tolerance pass. The target is the longer net, each
/// deviation is the member minus it, and the report changes nothing.
#[test]
fn routed_group_within_tolerance_passes() {
    let (mut session, nets) = two_nets();
    let short = route(&mut session, &nets[0], 3_000_000);
    let long = route(&mut session, &nets[1], 3_200_000);
    assert!(long > short && long - short < 1_000_000, "fixture lengths {short} and {long}");
    let group = create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":1_000_000}));

    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let prepared = || crate::board::power::voltage_drop::graph::PREPARED.with(std::cell::Cell::get);
    let start = prepared();
    let reply = session.execute(REPORT, &json!({})).unwrap();
    assert_eq!(prepared() - start, 1, "board geometry is prepared once per request, not per member net");
    // Each member reads the same as measuring its net alone.
    let project = session.snapshot().unwrap();
    for net in [&nets[0], &nets[1]] {
        let alone = crate::board::route_length::measure_two_pad_net(&project, view(&session), net.net);
        let reported = row(&reply["matching_group_report"]["groups"][0], net.net);
        assert_eq!((reported["status"].as_str(), reported["length_nm"].as_i64()), (Some(alone.status), alone.length_nm));
    }
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "the report must not touch the document");
    assert_eq!(reply["revision"], revision);
    let report = &reply["matching_group_report"];
    assert_eq!(report["version"], 1);
    assert_eq!(report["board"], json!(view(&session).target.board));
    let groups = report["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    let evaluated = &groups[0];
    assert_eq!(evaluated["group"], json!(group));
    assert_eq!(evaluated["status"], "pass", "{evaluated:#}");
    assert_eq!(evaluated["target"], json!({"basis":"longest_member","length_nm":long}));
    assert_eq!(evaluated["spread_nm"], long - short);
    assert_eq!(evaluated["unmeasured"], 0);
    let (first, second) = (row(evaluated, nets[0].net), row(evaluated, nets[1].net));
    assert_eq!(first["status"], "measured", "{first:#}");
    assert_eq!(first["length_nm"], short);
    assert_eq!(first["with_vias_nm"], short, "no vias, so barrels add nothing");
    assert_eq!(first["deviation_nm"], short - long);
    assert_eq!(first["within_tolerance"], true);
    assert_eq!(first["pads"].as_array().unwrap().len(), 2);
    assert_eq!(second["deviation_nm"], 0);
    assert_eq!(second["within_tolerance"], true);
    assert!(first["net_name"].is_string());
}

/// While zones are unpoured, members are judged by zone outlines from the same single board
/// preparation: the net whose trace its own zone's outline covers is `ambiguous`, the other
/// net is still `measured`, and the geometry is prepared once for both.
#[test]
fn unfilled_zone_outlines_share_one_preparation() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    let length = route(&mut session, &nets[1], 3_000_000);
    let [a, b] = nets[0].ends;
    let (x, y) = ((a.x_nm + b.x_nm) / 2, a.y_nm.min(b.y_nm) - 3_000_000);
    let layer = copper_layers(&session)[0];
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"net":nets[0].net,"points":[
                {"x_nm":x - 1_000_000,"y_nm":y - 1_000_000},{"x_nm":x + 1_000_000,"y_nm":y - 1_000_000},
                {"x_nm":x + 1_000_000,"y_nm":y + 1_000_000},{"x_nm":x - 1_000_000,"y_nm":y + 1_000_000}],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    assert!(view(&session).completed_zone_fill().is_none(), "the zone is unpoured");
    create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":1_000_000}));

    let prepared = || crate::board::power::voltage_drop::graph::PREPARED.with(std::cell::Cell::get);
    let start = prepared();
    let reply = session.execute(REPORT, &json!({})).unwrap();
    assert_eq!(prepared() - start, 1, "outline contacts reuse the request's prepared geometry");
    let evaluated = &reply["matching_group_report"]["groups"][0];
    let (covered, clear) = (row(evaluated, nets[0].net), row(evaluated, nets[1].net));
    assert_eq!(covered["status"], "ambiguous", "{covered:#}");
    assert!(covered["reasons"][0].as_str().unwrap().contains("same-net zone"), "{covered:#}");
    assert_eq!((clear["status"].as_str(), clear["length_nm"].as_i64()), (Some("measured"), Some(length)), "{clear:#}");
}

/// A member further from the reference than the tolerance fails the group with its signed
/// deviation; the reference itself is within at zero.
#[test]
fn member_outside_reference_tolerance_fails() {
    let (mut session, nets) = two_nets();
    let reference = route(&mut session, &nets[0], 3_000_000);
    let long = route(&mut session, &nets[1], 4_500_000);
    let group = create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), json!({"kind":"relative_to_reference","length_nm":1_000_000}));

    let reply = session.execute(REPORT, &json!({"group":group})).unwrap();
    let evaluated = &reply["matching_group_report"]["groups"][0];
    assert_eq!(evaluated["status"], "fail", "{evaluated:#}");
    assert_eq!(evaluated["target"], json!({"basis":"reference","length_nm":reference}));
    let (first, second) = (row(evaluated, nets[0].net), row(evaluated, nets[1].net));
    assert_eq!(first["reference"], true);
    assert_eq!(first["deviation_nm"], 0);
    assert_eq!(first["within_tolerance"], true);
    assert_eq!(second["reference"], false);
    assert_eq!(second["deviation_nm"], long - reference);
    assert!(long - reference > 1_000_000);
    assert_eq!(second["within_tolerance"], false);
}

/// An unrouted member and a member without two pads are listed with their reasons and no
/// length, and leave the group incomplete rather than passed or failed.
#[test]
fn unmeasurable_members_are_listed_with_reasons() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    session
        .apply(net_labels::ADD, &json!({"name":"SPARE","style":"local","x_nm":0,"y_nm":20_000_000,"expected_revision":session.revision()}))
        .unwrap();
    let project = session.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == "SPARE").unwrap().id;
    let spare = project.net_registry.records.iter().find(|record| record.primary.object == label).unwrap().id;
    create(&mut session, &[nets[0].net, nets[1].net, spare], None, json!({"kind":"absolute","length_nm":1_000_000}));

    let reply = session.execute(REPORT, &json!({})).unwrap();
    let evaluated = &reply["matching_group_report"]["groups"][0];
    assert_eq!(evaluated["status"], "incomplete", "{evaluated:#}");
    assert_eq!(evaluated["unmeasured"], 2);
    let unrouted = row(evaluated, nets[1].net);
    assert_eq!(unrouted["status"], "not_connected", "{unrouted:#}");
    assert_eq!(unrouted["length_nm"], Value::Null);
    assert_eq!(unrouted["deviation_nm"], Value::Null);
    assert_eq!(unrouted["within_tolerance"], Value::Null);
    assert!(!unrouted["reasons"].as_array().unwrap().is_empty());
    let padless = row(evaluated, spare);
    assert_ne!(padless["status"], "measured", "{padless:#}");
    assert!(!padless["reasons"].as_array().unwrap().is_empty());
    let routed = row(evaluated, nets[0].net);
    assert_eq!(routed["status"], "measured");
    assert_eq!(routed["within_tolerance"], Value::Null, "an absolute verdict needs every member");
}

/// A board without groups reports an empty list without preparing copper. An unknown group is not found.
#[test]
fn board_without_groups_reports_nothing() {
    let (mut session, _) = two_nets();
    let prepared = || crate::board::power::voltage_drop::graph::PREPARED.with(std::cell::Cell::get);
    let before = prepared();
    let reply = session.execute(REPORT, &json!({})).unwrap();
    assert_eq!(reply["matching_group_report"]["groups"], json!([]));
    let error = session.execute(REPORT, &json!({"group":Uuid::from_u128(7)})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(prepared(), before);
}

/// Measured members already further apart than an absolute tolerance fail the group even
/// while another member is unmeasured; within that bound the group stays incomplete.
#[test]
fn absolute_mismatch_is_proven_without_every_member() {
    let nets = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
    let length = |length_nm: Option<i64>| NetLength {
        name: None,
        status: if length_nm.is_some() { "measured" } else { "not_connected" },
        reasons: Vec::new(),
        pads: Vec::new(),
        length_nm,
        with_vias_nm: length_nm,
        stubs: 0,
    };
    let group = MatchingGroup {
        id: Uuid::from_u128(9),
        name: "lane".into(),
        members: nets.iter().map(|net| Member::Net { net: *net }).collect(),
        reference: None,
        tolerance: Tolerance::Absolute { length_nm: 100 },
    };
    let lengths = |second: i64| BTreeMap::from([(nets[0], length(Some(1_000))), (nets[1], length(Some(second))), (nets[2], length(None))]);
    let failed = evaluate(&group, &lengths(1_200));
    assert_eq!(failed["status"], "fail");
    assert_eq!(failed["members"][0]["within_tolerance"], false);
    assert_eq!(failed["members"][0]["deviation_nm"], -200);
    let open = evaluate(&group, &lengths(1_050));
    assert_eq!(open["status"], "incomplete");
    assert_eq!(open["members"][0]["within_tolerance"], Value::Null);
}
