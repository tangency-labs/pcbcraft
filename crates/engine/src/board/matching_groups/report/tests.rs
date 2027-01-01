//! Matching-group evaluation through the shared command path. Every net, footprint, track and
//! group enters through the ordinary commands.

use super::{REPORT, evaluate, measure_members};
use crate::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        matching_groups::{CREATE, MatchingGroup, Member, REMOVE, Tolerance},
        power::resolve_net_membership,
        route_length::MemberLength,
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
    pad_nets(2)
}

/// `2 * count` placed resistors in a row on a two-layer board, each neighbouring pair joined by
/// one two-pad net. Returns the session and the nets from left to right.
fn pad_nets(count: usize) -> (Session, Vec<PadNet>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..count * 2 {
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
    for pair in (0..count).map(|index| [2 * index, 2 * index + 1]) {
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
    assert_eq!(nets.len(), count, "the fixture has {count} two-pad nets");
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

/// A member whose route starts and ends with short pieces drawn inside its pads reads the full
/// drawn length, the same as measuring the net alone, so the group's spread compares the copper
/// actually drawn.
#[test]
fn pieces_drawn_inside_member_pads_count_in_the_report() {
    let (mut session, nets) = two_nets();
    let whole = route(&mut session, &nets[0], 3_000_000);
    let layer = copper_layers(&session)[0];
    let [a, b] = nets[1].ends;
    let top = a.y_nm.min(b.y_nm) - 3_000_000;
    let (inner_a, inner_b) = (Point { x_nm: a.x_nm + 50_000, y_nm: a.y_nm }, Point { x_nm: b.x_nm - 50_000, y_nm: b.y_nm });
    let points = [a, inner_a, Point { x_nm: inner_a.x_nm, y_nm: top }, Point { x_nm: inner_b.x_nm, y_nm: top }, inner_b, b];
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    let split = (a.y_nm - top) + (b.x_nm - a.x_nm) + (b.y_nm - top);
    create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":1_000_000}));

    let reply = session.execute(REPORT, &json!({})).unwrap();
    let evaluated = &reply["matching_group_report"]["groups"][0];
    let project = session.snapshot().unwrap();
    let alone = crate::board::route_length::measure_two_pad_net(&project, view(&session), nets[1].net);
    let reported = row(evaluated, nets[1].net);
    assert_eq!(reported["status"], "measured", "{reported:#}");
    assert_eq!(reported["length_nm"], split, "the pieces inside the pads count");
    assert_eq!(alone.length_nm, Some(split));
    assert_eq!(row(evaluated, nets[0].net)["length_nm"], whole);
    assert_eq!(evaluated["spread_nm"], (whole - split).abs());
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
    let length = |length_nm: Option<i64>| MemberLength {
        name: None,
        status: if length_nm.is_some() { "measured" } else { "not_connected" },
        reasons: Vec::new(),
        pads: Vec::new(),
        length_nm,
        with_vias_nm: length_nm,
        stubs: 0,
        series_parts: Vec::new(),
        objects: Vec::new(),
        objects_complete: false,
        nets: Vec::new(),
        pair: None,
        segments: Vec::new(),
        faults: Vec::new(),
    };
    let group = MatchingGroup {
        id: Uuid::from_u128(9),
        name: "lane".into(),
        members: nets.iter().map(|net| Member::Net { net: *net }).collect(),
        reference: None,
        tolerance: Tolerance::Absolute { length_nm: 100 },
        max_pair_skew_nm: None,
    };
    let lengths = |second: i64| {
        BTreeMap::from([
            (Member::Net { net: nets[0] }, length(Some(1_000))),
            (Member::Net { net: nets[1] }, length(Some(second))),
            (Member::Net { net: nets[2] }, length(None)),
        ])
    };
    let failed = evaluate(&group, &lengths(1_200), &Default::default());
    assert_eq!(failed["status"], "fail");
    assert_eq!(failed["members"][0]["within_tolerance"], false);
    assert_eq!(failed["members"][0]["deviation_nm"], -200);
    let open = evaluate(&group, &lengths(1_050), &Default::default());
    assert_eq!(open["status"], "incomplete");
    assert_eq!(open["members"][0]["within_tolerance"], Value::Null);
}

/// Two signal paths, each from a driver pad through one series resistor to a receiver pad.
/// Returns the session, each path's end pads, and each path's expected length.
fn two_paths(extra: i64) -> (Session, [(Value, Value); 2], [i64; 2]) {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, pad_on, resistor, route_u};
    let parts = vec![resistor(); 6];
    let (mut session, footprints) = chain_fixture(&parts, &[((0, "2"), (1, "1")), ((1, "2"), (2, "1")), ((3, "2"), (4, "1")), ((4, "2"), (5, "1"))]);
    let mut ends = Vec::new();
    let mut lengths = Vec::new();
    for (start, rise) in [(0, 3_000_000), (3, 3_000_000 + extra)] {
        let (from, first, from_at) = netted_pad(&session, &footprints[start]);
        let (to, second, to_at) = netted_pad(&session, &footprints[start + 2]);
        let (_, entry) = pad_on(&session, &footprints[start + 1], first);
        let (_, exit) = pad_on(&session, &footprints[start + 1], second);
        let routed = route_u(&mut session, from_at, entry, -rise) + route_u(&mut session, exit, to_at, 3_000_000);
        let span = ((exit.x_nm - entry.x_nm) as f64).hypot((exit.y_nm - entry.y_nm) as f64).round() as i64;
        ends.push((from, to));
        lengths.push(routed + span);
    }
    let ends: [(Value, Value); 2] = ends.try_into().unwrap();
    (session, ends, [lengths[0], lengths[1]])
}

/// A path member object.
fn path(ends: &(Value, Value)) -> Value {
    json!({"kind":"path","from":ends.0,"to":ends.1})
}

/// Path members are authored through the shared command, saved and reopened unchanged, and
/// measured through their series resistor: routed segments plus the resistor's pad span. A
/// tighter tolerance set by update turns the same lengths into a failure.
#[test]
fn path_members_are_measured_through_series_parts() {
    use crate::{
        board::matching_groups::UPDATE,
        persistence::{decode_documents, encode_documents},
    };
    let (mut session, ends, lengths) = two_paths(200_000);
    let params = json!({"expected_revision":session.revision(),"name":"RGMII TX","members":[path(&ends[0]),path(&ends[1])],
        "reference":path(&ends[0]),"tolerance":{"kind":"relative_to_reference","length_nm":1_000_000}});
    let created = session.execute(CREATE, &params).unwrap();
    let group = created["matching_group"]["id"].clone();
    assert_eq!(created["matching_group"]["reference"], path(&ends[0]));

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reopened.project().unwrap().board.matching_groups, session.project().unwrap().board.matching_groups);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved, "a reopened group saves byte for byte");

    let reply = session.execute(REPORT, &json!({"group":group})).unwrap();
    let evaluated = &reply["matching_group_report"]["groups"][0];
    assert_eq!(evaluated["status"], "pass", "{evaluated:#}");
    let rows = evaluated["members"].as_array().unwrap();
    let row = |ends: &(Value, Value)| rows.iter().find(|row| row["member"] == path(ends)).expect("every member is reported");
    let (first, second) = (row(&ends[0]), row(&ends[1]));
    assert_eq!(first["status"], "measured", "{first:#}");
    assert_eq!(first["length_nm"], lengths[0]);
    assert_eq!(first["series_parts"].as_array().unwrap().len(), 1);
    assert_eq!(first["net_name"], Value::Null);
    assert_eq!(second["length_nm"], lengths[1]);
    assert_eq!(second["deviation_nm"], lengths[1] - lengths[0]);
    assert_eq!(lengths[1] - lengths[0], 400_000, "the second path rises 0.2 mm higher on its first segment");

    let mut tighter = params.clone();
    tighter["expected_revision"] = json!(session.revision());
    tighter["group"] = group.clone();
    tighter["tolerance"] = json!({"kind":"relative_to_reference","length_nm":100_000});
    session.execute(UPDATE, &tighter).unwrap();
    let reply = session.execute(REPORT, &json!({"group":group})).unwrap();
    let evaluated = &reply["matching_group_report"]["groups"][0];
    assert_eq!(evaluated["status"], "fail", "{evaluated:#}");
}

/// A board with a path member saves as format 89, which older builds report as newer. It keeps a
/// solder mask rule beside it, refuses other headers, and requires the member; without path members
/// the board returns to its earlier format and bytes.
#[test]
fn path_members_save_under_their_own_board_format() {
    use crate::{
        board::matching_groups::REMOVE,
        persistence::{Documents, decode_documents, encode_documents},
    };
    let bytes = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
    let board = |documents: &Documents| documents.iter().find(|(path, _)| path.ends_with("/board.json")).map(|(path, _)| path.clone()).unwrap();
    let relabel = |documents: &Documents, format: &str| {
        let path = board(documents);
        let text = String::from_utf8(documents[&path].clone()).unwrap();
        let start = text.find("pcbcraft-board/").unwrap();
        let end = start + text[start..].find('"').unwrap();
        let mut changed = documents.clone();
        changed.insert(path, format!("{}{format}{}", &text[..start], &text[end..]).into_bytes());
        decode_documents(&changed).unwrap_err()
    };
    let (mut session, ends, _) = two_paths(0);
    let plain = bytes(&session);
    let params = json!({"expected_revision":session.revision(),"name":"TX","members":[path(&ends[0]),path(&ends[1])],
        "reference":null,"tolerance":{"kind":"absolute","length_nm":1_000_000}});
    let created = session.execute(CREATE, &params).unwrap();
    let grouped = bytes(&session);
    let header = "\"format\": \"pcbcraft-board/89\"";
    assert!(String::from_utf8_lossy(&grouped[&board(&grouped)]).contains(header));
    assert!(relabel(&grouped, "pcbcraft-board/87").contains("path members require board format pcbcraft-board/89"));
    assert!(relabel(&plain, "pcbcraft-board/89").contains("that format requires one"));

    let values = json!(crate::board::rules::Values::default());
    let target = view(&session).target.board;
    let rules = json!({"board":target,"rules":values,"solder_mask":{"min_mask_sliver_nm":100_000},"expected_revision":session.revision()});
    session.apply(crate::SET_RULES, &rules).unwrap();
    let ruled = bytes(&session);
    assert!(String::from_utf8_lossy(&ruled[&board(&ruled)]).contains(header));
    let reopened = decode_documents(&ruled).unwrap();
    assert!(reopened.board.rules.as_ref().is_some_and(crate::board::rules::Settings::has_mask_rule));
    assert_eq!(encode_documents(reopened).unwrap(), ruled);

    let set_follow = |session: &mut Session, mode: &str| {
        session.execute("pcb.set_dimension_follow", &json!({"mode":mode,"expected_revision":session.revision()})).unwrap();
    };
    set_follow(&mut session, "keep_layout");
    let combined = bytes(&session);
    let combined_board = String::from_utf8_lossy(&combined[&board(&combined)]);
    assert!(combined_board.contains("\"format\": \"pcbcraft-board/90\""));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    session.open_snapshot(reopened);
    set_follow(&mut session, "least_movement");
    assert_eq!(bytes(&session), ruled);

    session.apply(crate::SET_RULES, &json!({"board":target,"rules":null,"expected_revision":session.revision()})).unwrap();
    assert_eq!(bytes(&session), grouped);

    // A code selects format 91, which carries the path members too.
    let silk = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Silkscreen).unwrap().id;
    let code = json!({"layer":silk,"points":[{"x_nm":0,"y_nm":0}],"closed":false,
        "code":{"symbology":"qr","content":"A1","module_nm":300_000},"expected_revision":session.revision()});
    session.apply(crate::ADD_DRAWING, &code).unwrap();
    let coded = bytes(&session);
    assert!(String::from_utf8_lossy(&coded[&board(&coded)]).contains("\"format\": \"pcbcraft-board/91\""));
    let reopened = decode_documents(&coded).unwrap();
    assert!(crate::board::matching_groups::has_path_members(&reopened.board.matching_groups));
    assert_eq!(encode_documents(reopened).unwrap(), coded);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(bytes(&session), grouped);
    session.execute(REMOVE, &json!({"group":created["matching_group"]["id"],"expected_revision":session.revision()})).unwrap();
    assert_eq!(bytes(&session), plain);
}

/// A board whose pad overrides were all reset keeps format 60 once its path members, saved and
/// reopened in between, are removed.
#[test]
fn path_members_keep_the_pad_override_marker_across_a_reopen() {
    use crate::{
        board::matching_groups::REMOVE,
        persistence::{decode_documents, encode_documents},
    };
    let (mut session, ends, _) = two_paths(0);
    let mut project = (*session.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).pad_override_format = true;
    session.open_snapshot(std::sync::Arc::new(project));
    let flagged = encode_documents(session.snapshot().unwrap()).unwrap();
    let params = json!({"expected_revision":session.revision(),"name":"TX","members":[path(&ends[0]),path(&ends[1])],
        "reference":null,"tolerance":{"kind":"absolute","length_nm":1_000_000}});
    let created = session.execute(CREATE, &params).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut session = Session::default();
    session.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    session.execute(REMOVE, &json!({"group":created["matching_group"]["id"],"expected_revision":session.revision()})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), flagged);
}

/// A path member is checked when an edit adds it: the pads must differ, be placed and be on
/// nets, and one chain of two-pad series parts must join them. Malformed pad addresses are
/// shape errors. Every refusal leaves the revision unchanged.
#[test]
fn path_members_are_validated_when_added() {
    let (mut session, ends, _) = two_paths(0);
    let revision = session.revision();
    let attempt = |session: &mut Session, members: Value| {
        session
            .execute(
                CREATE,
                &json!({"expected_revision":session.revision(),"name":"bad","members":members,
                "tolerance":{"kind":"absolute","length_nm":1_000_000}}),
            )
            .unwrap_err()
    };
    let reason = |error: &crate::CommandError| error.details()["reason"].clone();
    let good = path(&ends[1]);
    let footprint = ends[0].0["footprint"].as_str().unwrap().to_owned();
    let other_pad = if ends[0].0["pad"] == "1" { "2" } else { "1" };
    let cases = [
        (json!({"kind":"path","from":ends[0].0,"to":ends[0].0}), "same_pad"),
        (json!({"kind":"path","from":{"footprint":"footprint-999","pad":"1"},"to":ends[0].1}), "unknown_pad"),
        (json!({"kind":"path","from":{"footprint":footprint,"pad":other_pad},"to":ends[0].1}), "pad_without_net"),
        (json!({"kind":"path","from":ends[0].0,"to":ends[1].1}), "no_series_chain"),
    ];
    for (member, expected) in cases {
        let error = attempt(&mut session, json!([member, good]));
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{expected}: {error}");
        assert_eq!(reason(&error), json!(expected), "{error}");
    }
    for malformed in [
        json!({"kind":"path","from":["footprint-1","1"],"to":ends[0].1}),
        json!({"kind":"path","from":{"footprint":"R1","pad":"1"},"to":ends[0].1}),
        json!({"kind":"path","from":ends[0].0,"to":ends[0].1,"through":[]}),
    ] {
        let error = attempt(&mut session, json!([malformed, good]));
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
        assert_eq!(reason(&error), Value::Null, "a shape error names no rule: {error}");
    }
    assert_eq!(session.revision(), revision);
}

/// Make a differential pair of two nets through `nets.create_pair` and return its UUID.
fn make_pair(session: &mut Session, positive: Uuid, negative: Uuid) -> Uuid {
    let pair = crate::nets::new_pair_id().unwrap();
    session
        .apply(
            crate::nets::CREATE_PAIR,
            &json!({"pair":pair,"name":"USB_D","positive":positive,"negative":negative,"expected_revision":session.revision()}),
        )
        .unwrap();
    pair
}

/// A pair member is the mean of its two routed sides, with its signed skew beside it, and is
/// compared against a net member under the group's reference rule. The report lists both
/// sides with their nets and lengths.
#[test]
fn pair_member_is_the_mean_of_its_sides_with_skew() {
    let (mut session, nets) = pad_nets(3);
    let positive = route(&mut session, &nets[0], 3_000_000);
    let negative = route(&mut session, &nets[1], 3_300_000);
    let single = route(&mut session, &nets[2], 3_000_000);
    assert_eq!(negative - positive, 600_000, "the negative side rises 0.3 mm higher");
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    let pair_member = json!({"kind":"pair","pair":pair});
    let reply = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"USB","members":[{"kind":"net","net":nets[2].net},pair_member],
            "reference":{"kind":"net","net":nets[2].net},"tolerance":{"kind":"relative_to_reference","length_nm":500_000}}),
        )
        .unwrap();
    let group = reply["matching_group"]["id"].clone();
    assert_eq!(reply["matching_group"]["members"][1], pair_member, "pairs sort after nets");

    let evaluated = &session.execute(REPORT, &json!({"group":group})).unwrap()["matching_group_report"]["groups"][0];
    let rows = evaluated["members"].as_array().unwrap();
    let pair_row = rows.iter().find(|row| row["member"] == pair_member).unwrap();
    let mean = (positive + negative) / 2;
    assert_eq!(pair_row["status"], "measured", "{pair_row:#}");
    assert_eq!(pair_row["length_nm"], mean);
    assert_eq!(pair_row["with_vias_nm"], mean);
    assert_eq!(pair_row["deviation_nm"], mean - single);
    assert_eq!(mean - single, 300_000);
    assert_eq!(pair_row["within_tolerance"], true);
    assert_eq!(pair_row["pads"].as_array().unwrap().len(), 4);
    let detail = &pair_row["pair"];
    assert_eq!(detail["name"], "USB_D");
    assert_eq!(detail["skew_nm"], positive - negative);
    assert_eq!(detail["positive"]["net"], json!(nets[0].net));
    assert_eq!(detail["positive"]["length_nm"], positive);
    assert_eq!(detail["negative"]["net"], json!(nets[1].net));
    assert_eq!(detail["negative"]["length_nm"], negative);
    let net_row = rows.iter().find(|row| row["member"]["kind"] == "net").unwrap();
    assert_eq!(net_row["pair"], Value::Null);
    assert_eq!(net_row["length_nm"], single);
    assert_eq!(evaluated["status"], "pass", "the skew is reported, not compared: {evaluated:#}");

    // The same lengths fail once the tolerance is tighter than the pair's deviation.
    session
        .execute(
            crate::board::matching_groups::UPDATE,
            &json!({"expected_revision":session.revision(),"group":group,"name":"USB","members":[{"kind":"net","net":nets[2].net},pair_member],
            "reference":{"kind":"net","net":nets[2].net},"tolerance":{"kind":"relative_to_reference","length_nm":200_000}}),
        )
        .unwrap();
    let evaluated = &session.execute(REPORT, &json!({"group":group})).unwrap()["matching_group_report"]["groups"][0];
    assert_eq!(evaluated["status"], "fail", "{evaluated:#}");
}

/// A pair with one unrouted side has no member length and takes that side's status; a pair
/// removed after it joined a group stays a member, reported as unavailable.
#[test]
fn pair_member_without_both_sides_is_not_measured() {
    let (mut session, nets) = pad_nets(3);
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[2], 3_000_000);
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    let pair_member = json!({"kind":"pair","pair":pair});
    let reply = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"USB","members":[{"kind":"net","net":nets[2].net},pair_member],
            "tolerance":{"kind":"absolute","length_nm":500_000},"max_pair_skew_nm":100_000}),
        )
        .unwrap();
    let group = reply["matching_group"]["id"].clone();
    let report = |session: &mut Session| session.execute(REPORT, &json!({"group":group})).unwrap()["matching_group_report"]["groups"][0].clone();
    let evaluated = report(&mut session);
    let row = evaluated["members"].as_array().unwrap().iter().find(|row| row["member"] == pair_member).unwrap().clone();
    assert_eq!(row["status"], "not_connected", "{row:#}");
    assert_eq!(row["length_nm"], Value::Null);
    assert_eq!(row["pair"]["skew_nm"], Value::Null);
    assert_eq!(row["pair_skew"], json!({"limit_nm":100_000,"skew_nm":null,"within_limit":null}), "an unknown skew is not passed");
    assert_eq!(row["failures"], json!([]));
    assert_eq!(row["pair"]["positive"]["status"], "measured");
    let reasons = row["reasons"].as_array().unwrap();
    assert!(!reasons.is_empty(), "the unrouted side explains the status: {row:#}");
    assert!(reasons.iter().all(|reason| reason.as_str().unwrap().starts_with("negative: ")), "{row:#}");
    assert_eq!(evaluated["status"], "incomplete");

    session.apply(crate::nets::REMOVE_PAIR, &json!({"pair":pair,"expected_revision":session.revision()})).unwrap();
    let evaluated = report(&mut session);
    let row = evaluated["members"].as_array().unwrap().iter().find(|row| row["member"] == pair_member).unwrap().clone();
    assert_eq!(row["status"], "unavailable", "{row:#}");
    let inspected = session.execute(crate::board::matching_groups::INSPECT, &json!({"group":group})).unwrap();
    assert_eq!(inspected["matching_group"]["historical_members"], json!([pair_member]));

    // The removed pair's UUID stays reserved while the group lists it; a fresh UUID is accepted.
    let reuse = json!({"pair":pair,"name":"OTHER","positive":nets[2].net,"negative":nets[1].net,"expected_revision":session.revision()});
    let error = session.apply(crate::nets::CREATE_PAIR, &reuse).unwrap_err();
    assert!(error.to_string().contains("matching group still lists"), "{error}");
    make_pair(&mut session, nets[2].net, nets[1].net);
    let inspected = session.execute(crate::board::matching_groups::INSPECT, &json!({"group":group})).unwrap();
    assert_eq!(inspected["matching_group"]["historical_members"], json!([pair_member]));
}

/// A group's pair skew limit fails a pair whose |skew| exceeds it, with `pair_skew` named apart
/// from the length check, and passes one within it; without a limit the same skew passes.
#[test]
fn pair_skew_limit_fails_a_skewed_pair() {
    let (mut session, nets) = pad_nets(3);
    let positive = route(&mut session, &nets[0], 3_000_000);
    let negative = route(&mut session, &nets[1], 3_300_000);
    let single = route(&mut session, &nets[2], 3_150_000);
    assert_eq!(negative - positive, 600_000);
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    let pair_member = json!({"kind":"pair","pair":pair});
    let params = |session: &Session, limit: Value| {
        json!({"expected_revision":session.revision(),"name":"USB","members":[{"kind":"net","net":nets[2].net},pair_member],
            "reference":{"kind":"net","net":nets[2].net},"tolerance":{"kind":"relative_to_reference","length_nm":100_000},
            "max_pair_skew_nm":limit})
    };
    let group = session.execute(CREATE, &params(&session, Value::Null)).unwrap()["matching_group"]["id"].clone();
    let report = |session: &mut Session| {
        let result = session.execute(REPORT, &json!({"group":group})).unwrap();
        assert_eq!(result["matching_group_report"]["version"], 2);
        result["matching_group_report"]["groups"][0].clone()
    };
    assert_eq!(session.execute(REPORT, &json!({})).unwrap()["matching_group_report"]["version"], 2);
    let pair_row = |evaluated: &Value| evaluated["members"].as_array().unwrap().iter().find(|row| row["member"] == pair_member).unwrap().clone();

    let unlimited = report(&mut session);
    assert_eq!((positive + negative) / 2 - single, 0, "the mean matches the reference");
    assert_eq!(unlimited["status"], "pass", "{unlimited:#}");
    assert_eq!(unlimited["max_pair_skew_nm"], Value::Null);
    assert_eq!(pair_row(&unlimited)["pair_skew"], Value::Null);
    assert_eq!(pair_row(&unlimited)["failures"], json!([]));

    for (limit, within, status) in [(600_000, true, "pass"), (700_000, true, "pass"), (599_999, false, "fail"), (500_000, false, "fail")] {
        let mut update = params(&session, json!(limit));
        update["group"] = group.clone();
        session.execute(crate::board::matching_groups::UPDATE, &update).unwrap();
        let evaluated = report(&mut session);
        let row = pair_row(&evaluated);
        assert_eq!(evaluated["status"], status, "{limit}: {evaluated:#}");
        assert_eq!(evaluated["max_pair_skew_nm"], limit);
        assert_eq!(row["within_tolerance"], true, "the length check is separate");
        assert_eq!(row["pair_skew"], json!({"limit_nm":limit,"skew_nm":positive - negative,"within_limit":within}));
        assert_eq!(row["failures"], if within { json!([]) } else { json!(["pair_skew"]) }, "{limit}");
        let net_row = evaluated["members"].as_array().unwrap().iter().find(|row| row["member"]["kind"] == "net").unwrap().clone();
        assert_eq!(net_row["pair_skew"], Value::Null, "net members have no skew check");
    }
}

/// Horizontal front-copper tracks above `y_nm` (toward negative y), left to right.
fn tracks_above(session: &Session, y_nm: i64) -> Vec<Uuid> {
    let mut tracks: Vec<_> =
        view(session).tracks().iter().filter(|track| track.start.y_nm == track.end.y_nm && track.start.y_nm < y_nm).cloned().collect();
    tracks.sort_by_key(|track| track.start.x_nm.min(track.end.x_nm));
    tracks.into_iter().map(|track| track.id).collect()
}

/// Tune toward a group at the current revision; bumps rise toward negative y, away from pads.
fn tune_to_group(session: &mut Session, track: Uuid, group: &Value, member: Value) -> Result<Value, crate::CommandError> {
    session.execute(
        crate::TUNE_TRACK_LENGTH,
        &json!({"expected_revision":session.revision(),"track":track,"group":group,"member":member,
            "amplitude_max_nm":3_000_000,"side":"left"}),
    )
}

/// The report's row for `member` in one group.
fn member_row(session: &mut Session, group: &Value, member: &Value) -> Value {
    let reply = session.execute(REPORT, &json!({"group":group})).unwrap();
    let evaluated = &reply["matching_group_report"]["groups"][0];
    evaluated["members"].as_array().unwrap().iter().find(|row| &row["member"] == member).cloned().unwrap()
}

/// A net member tuned toward its group reaches the group's target, the longest member, in one
/// undo step; the group report then passes with the member's deviation within 1 µm.
#[test]
fn tuning_a_net_member_reaches_the_group_target() {
    let (mut session, nets) = two_nets();
    let short = route(&mut session, &nets[0], 3_000_000);
    let long = route(&mut session, &nets[1], 4_500_000);
    let group = json!(create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":100_000})));
    let member = json!({"kind":"net","net":nets[0].net});
    let track = tracks_above(&session, nets[0].ends[0].y_nm)[0];
    let revision = session.revision();

    let reply = tune_to_group(&mut session, track, &group, member.clone()).unwrap();
    assert_eq!(session.revision(), revision + 1, "one tuning is one edit");
    let length = &reply["tune_track_length"]["length"];
    assert_eq!(
        (length["scope"].clone(), length["before_nm"].clone(), length["target_nm"].clone()),
        (json!("group_member"), json!(short), json!(long))
    );
    assert_eq!(length["matching_group"]["group"], group);
    assert_eq!(length["matching_group"]["member"], member);
    assert_eq!(length["matching_group"]["basis"], "longest_member");
    assert_eq!(reply["tune_track_length"]["requested_added_nm"], long - short);
    let row = member_row(&mut session, &group, &member);
    assert!(row["deviation_nm"].as_i64().unwrap().abs() <= 1_000, "{row:#}");
    assert_eq!(row["within_tolerance"], true);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(member_row(&mut session, &group, &member)["length_nm"], short, "one Undo restores the member");
}

/// A path member tuned toward its group gets the group target less the member's full path
/// length, through its series resistor, added to one of its segments; the group report then
/// measures it at the target within 1 µm.
#[test]
fn tuning_a_path_member_reaches_the_group_target() {
    let (mut session, ends, lengths) = two_paths(1_000_000);
    let created = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"RGMII TX","members":[path(&ends[0]),path(&ends[1])],
            "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    let group = created["matching_group"]["id"].clone();
    let track = tracks_above(&session, 0)[0];
    let reply = tune_to_group(&mut session, track, &group, path(&ends[0])).unwrap();
    let length = &reply["tune_track_length"]["length"];
    assert_eq!((length["before_nm"].clone(), length["target_nm"].clone()), (json!(lengths[0]), json!(lengths[1])));
    assert_eq!(reply["tune_track_length"]["requested_added_nm"], lengths[1] - lengths[0]);
    let row = member_row(&mut session, &group, &path(&ends[0]));
    assert!((row["length_nm"].as_i64().unwrap() - lengths[1]).abs() <= 1_000, "{row:#}");
    assert_eq!(row["series_parts"].as_array().unwrap().len(), 1);
    let reply = session.execute(REPORT, &json!({"group":group})).unwrap();
    assert_eq!(reply["matching_group_report"]["groups"][0]["status"], "pass");
}

/// A group of a clock path and a shorter data path, each through one series resistor, with the
/// clock as reference. Returns the session, the group UUID, the data and clock members, and their
/// expected lengths in that order.
fn clock_and_data() -> (Session, Value, [Value; 2], [i64; 2]) {
    let (mut session, ends, lengths) = two_paths(1_000_000);
    let (data, clock) = (path(&ends[0]), path(&ends[1]));
    let created = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"SPI","members":[data,clock],"reference":clock,
            "tolerance":{"kind":"relative_to_reference","length_nm":100_000}}),
        )
        .unwrap();
    (session, created["matching_group"]["id"].clone(), [data, clock], lengths)
}

/// A path member's report row lists each net it crosses with its own routed length, the length
/// it still needs to reach the group target, and the track the tuner would meander by default:
/// the longest straight track on its path, the first in walking order among equals. Net members
/// carry no segments and no tuning.
#[test]
fn path_rows_report_segments_needed_length_and_default_track() {
    let (mut session, group, [data, clock], lengths) = clock_and_data();
    let row = member_row(&mut session, &group, &data);
    let segments = row["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 2, "{row:#}");
    for (index, segment) in segments.iter().enumerate() {
        assert_eq!(segment["index"], index);
        assert_eq!(segment["status"], "measured");
        assert!(segment["net"].is_string(), "each crossed net has a persistent identity: {segment:#}");
    }
    let routed: i64 = segments.iter().map(|segment| segment["length_nm"].as_i64().unwrap()).sum();
    assert!(routed < lengths[0] && lengths[0] - routed < 2_000_000, "the resistor span is the rest of the path: {row:#}");
    assert_eq!(segments[0]["from"], data["from"]);
    assert_eq!(segments[1]["to"], data["to"]);

    let tuning = &row["tuning"];
    assert_eq!(tuning["needed_nm"], lengths[1] - lengths[0], "{row:#}");
    let first = tracks_above(&session, 0)[0];
    assert_eq!(tuning["track"], json!(first), "the first segment's crossing track is the longest, first among equals");
    assert_eq!(tuning["segment"], 0);
    let track = view(&session).tracks().iter().find(|track| track.id == first).unwrap().clone();
    assert_eq!(tuning["track_length_nm"], track.length_nm());
    assert_eq!(tuning["reason"], Value::Null);
    assert_eq!(member_row(&mut session, &group, &clock)["tuning"]["needed_nm"], 0, "the reference needs nothing");

    let (mut nets_session, nets) = two_nets();
    route(&mut nets_session, &nets[0], 3_000_000);
    route(&mut nets_session, &nets[1], 4_500_000);
    let nets_group = json!(create(&mut nets_session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":100_000})));
    let net_row = member_row(&mut nets_session, &nets_group, &json!({"kind":"net","net":nets[0].net}));
    assert_eq!((net_row["segments"].clone(), net_row["tuning"].clone()), (json!([]), Value::Null));
}

/// A path whose longest track lies past the first 1000 objects of its walk still gets that track
/// as its default: the selection reads the whole measured path, while the `pcb.measure_signal_path`
/// reply lists only the first 1000 objects with the full total.
#[test]
fn the_default_track_past_a_thousand_path_objects_is_the_longest() {
    use crate::board::route_length::signal_path::{
        MEASURE_SIGNAL_PATH,
        tests::{chain_fixture, netted_pad, pad_on, resistor, route_u},
    };
    let parts = vec![resistor(); 6];
    let (mut session, footprints) = chain_fixture(&parts, &[((0, "2"), (1, "1")), ((1, "2"), (2, "1")), ((3, "2"), (4, "1")), ((4, "2"), (5, "1"))]);
    let layer = copper_layers(&session)[0];
    let mut members = Vec::new();
    for start in [0, 3] {
        let (from, first, from_at) = netted_pad(&session, &footprints[start]);
        let (to, second, to_at) = netted_pad(&session, &footprints[start + 2]);
        let (_, entry) = pad_on(&session, &footprints[start + 1], first);
        let (_, exit) = pad_on(&session, &footprints[start + 1], second);
        if start == 0 {
            // Down from the driver, a serpentine of short legs away from the resistor, then one
            // long leg back under it and up into its pad: the long leg is walked last.
            let top = from_at.y_nm - 2_000_000;
            let mut points = vec![from_at, Point { x_nm: from_at.x_nm, y_nm: top }];
            // An odd count ends the last tooth low, so the return leg continues straight down.
            for tooth in 1..=601 {
                let x = from_at.x_nm - tooth * 250_000;
                let (near, far) = if tooth % 2 == 1 { (top, top - 1_000_000) } else { (top - 1_000_000, top) };
                points.push(Point { x_nm: x, y_nm: near });
                points.push(Point { x_nm: x, y_nm: far });
            }
            let bottom = top - 3_000_000;
            let last = *points.last().unwrap();
            points.extend([Point { x_nm: last.x_nm, y_nm: bottom }, Point { x_nm: entry.x_nm, y_nm: bottom }, entry]);
            let mut begin = 0;
            while begin + 1 < points.len() {
                let end = (begin + crate::board::track::MAX_PATH_POINTS - 1).min(points.len() - 1);
                session
                    .apply(
                        ADD_TRACKS,
                        &json!({"layer":layer,"points":&points[begin..=end],"width_nm":200_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
                begin = end;
            }
        } else {
            route_u(&mut session, from_at, entry, -3_000_000);
        }
        route_u(&mut session, exit, to_at, 3_000_000);
        members.push(path(&(from, to)));
    }
    let longest = view(&session).tracks().iter().max_by_key(|track| track.length_nm()).cloned().unwrap();
    let created = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"LONG","members":[members[0],members[1]],
            "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    let group = created["matching_group"]["id"].clone();

    let reply = session.execute(MEASURE_SIGNAL_PATH, &json!({"from":members[0]["from"],"to":members[0]["to"]})).unwrap();
    let segment = &reply["signal_path"]["segments"][0];
    assert_eq!(segment["status"], "measured", "{}", segment["reasons"]);
    let listed = segment["objects"].as_array().unwrap();
    assert_eq!(listed.len(), 1000, "the reply caps the list");
    assert!(segment["object_total"].as_u64().unwrap() > 1000, "{}", segment["object_total"]);
    assert!(!listed.contains(&json!(longest.id)), "the longest track is past the reply's cap");

    let row = member_row(&mut session, &group, &members[0]);
    assert_eq!(row["status"], "measured", "{}", row["reasons"]);
    let tuning = &row["tuning"];
    assert_eq!(tuning["track"], json!(longest.id), "{tuning:#}");
    assert_eq!(tuning["track_length_nm"], longest.length_nm());
    assert_eq!(tuning["segment"], 0);
}

/// The data path, tuned toward the clock without naming a track, is meandered on its default
/// segment until the whole path reaches the clock's length. Saved and reopened, the group report
/// is unchanged and still agrees with the path's own measurement.
#[test]
fn tuning_a_path_by_its_default_segment_survives_save_and_reopen() {
    use crate::{
        board::route_length::signal_path::MEASURE_SIGNAL_PATH,
        persistence::{decode_documents, encode_documents},
    };
    let (mut session, group, [data, clock], lengths) = clock_and_data();
    let default = member_row(&mut session, &group, &data)["tuning"]["track"].clone();
    let revision = session.revision();
    let reply = session
        .execute(
            crate::TUNE_TRACK_LENGTH,
            &json!({"expected_revision":revision,"group":group,"member":data,"amplitude_max_nm":3_000_000,"side":"left"}),
        )
        .unwrap();
    assert_eq!(session.revision(), revision + 1, "one tuning is one edit");
    let tuned = &reply["tune_track_length"];
    assert_eq!(tuned["track"], default, "{tuned:#}");
    assert_eq!(tuned["track_source"], "longest_path_segment");
    assert_eq!((tuned["length"]["before_nm"].clone(), tuned["length"]["target_nm"].clone()), (json!(lengths[0]), json!(lengths[1])));

    let report = |session: &mut Session| session.execute(REPORT, &json!({"group":group})).unwrap()["matching_group_report"].clone();
    let before = report(&mut session);
    assert_eq!(before["groups"][0]["status"], "pass", "{before:#}");
    let row = member_row(&mut session, &group, &data);
    assert!((row["length_nm"].as_i64().unwrap() - lengths[1]).abs() <= 1_000, "{row:#}");
    assert!(row["tuning"]["needed_nm"].as_i64().unwrap() <= 1_000, "{row:#}");

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(report(&mut reopened), before, "the reopened board reports the same group");
    for member in [&data, &clock] {
        let measured = reopened.execute(MEASURE_SIGNAL_PATH, &json!({"from":member["from"],"to":member["to"]})).unwrap();
        assert_eq!(measured["signal_path"]["length_nm"], member_row(&mut reopened, &group, member)["length_nm"], "{member}");
    }
}

/// Without a track, only a path member is tuned: a net member and an added length are refused,
/// with the board unchanged.
#[test]
fn tuning_without_a_track_needs_a_path_member() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 4_500_000);
    let group = json!(create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":100_000})));
    let revision = session.revision();
    for params in [
        json!({"expected_revision":revision,"group":group,"member":{"kind":"net","net":nets[0].net},"amplitude_max_nm":3_000_000}),
        json!({"expected_revision":revision,"add_length_nm":1_000_000,"amplitude_max_nm":3_000_000}),
    ] {
        let error = session.execute(crate::TUNE_TRACK_LENGTH, &params).unwrap_err().to_string();
        assert!(error.contains("track is required"), "{params}: {error}");
        assert_eq!(session.revision(), revision);
    }
}

/// Tuning toward a group is refused, with the board unchanged, for an unknown group, a member
/// outside the group, a track off the member's path, a target given as well, a member already
/// within tolerance and a member longer than the target.
#[test]
fn tuning_toward_a_group_refuses_bad_requests() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 4_500_000);
    let absolute = json!(create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":100_000})));
    let relative =
        json!(create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), json!({"kind":"relative_to_reference","length_nm":100_000})));
    let (short, long) = (json!({"kind":"net","net":nets[0].net}), json!({"kind":"net","net":nets[1].net}));
    let tracks = tracks_above(&session, nets[0].ends[0].y_nm);
    let revision = session.revision();
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();

    let error = tune_to_group(&mut session, tracks[0], &json!(Uuid::from_u128(7)), short.clone()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
    let stranger = json!({"kind":"net","net":Uuid::from_u128(8)});
    let error = tune_to_group(&mut session, tracks[0], &absolute, stranger).unwrap_err();
    assert!(error.to_string().contains("is not in matching group"), "{error}");
    let error = tune_to_group(&mut session, tracks[1], &absolute, short.clone()).unwrap_err();
    assert!(error.to_string().contains("is not on the member's measured path"), "{error}");
    let error = tune_to_group(&mut session, tracks[0], &absolute, long.clone()).unwrap_err();
    assert!(error.to_string().contains("is not on the member's measured path"), "{error}");
    let error = tune_to_group(&mut session, tracks[1], &absolute, long.clone()).unwrap_err();
    assert!(error.to_string().contains("already within the group's 100000 nm tolerance"), "{error}");
    let error = tune_to_group(&mut session, tracks[1], &relative, long).unwrap_err();
    assert!(error.to_string().contains("longer than the group's"), "{error}");
    for extra in [json!({"target_length_nm":50_000_000}), json!({"add_length_nm":1_000_000}), json!({"member":null})] {
        let mut params =
            json!({"expected_revision":session.revision(),"track":tracks[0],"group":absolute,"member":short,"amplitude_max_nm":3_000_000});
        for (key, value) in extra.as_object().unwrap() {
            match value {
                Value::Null => drop(params.as_object_mut().unwrap().remove(key)),
                value => params[key] = value.clone(),
            }
        }
        let error = session.execute(crate::TUNE_TRACK_LENGTH, &params).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{extra}: {error}");
        assert!(error.to_string().contains("exactly one") || error.to_string().contains("given together"), "{extra}: {error}");
    }
    assert_eq!(session.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before, "refusals change nothing");
}

/// A track that a longer, target-deciding member also uses is refused: both members would grow by
/// the same amount, so the group would stay as far apart. A longer member elsewhere is no obstacle.
#[test]
fn tuning_a_track_shared_with_the_target_member_is_refused() {
    let (mut session, ends, lengths) = two_paths(1_000_000);
    let project = session.snapshot().unwrap();
    let member: Member = serde_json::from_value(path(&ends[0])).unwrap();
    let crossed = measure_members(&project, view(&session), [member].iter())[&member].nets.clone();
    assert_eq!(crossed.len(), 2, "the path crosses a net on each side of its resistor");
    // The path runs through the net, so it is the longer of the two and shares the net's copper.
    let net = json!({"kind":"net","net":crossed[0]});
    let track = tracks_above(&session, 0)[0];
    let new_group = |session: &mut Session, members: Value, reference: Value, tolerance: &str| {
        let mut params = json!({"expected_revision":session.revision(),"name":"shared","members":members,
            "tolerance":{"kind":tolerance,"length_nm":100_000}});
        if !reference.is_null() {
            params["reference"] = reference;
        }
        session.execute(CREATE, &params).unwrap()["matching_group"]["id"].clone()
    };
    let absolute = new_group(&mut session, json!([net, path(&ends[0])]), Value::Null, "absolute");
    let relative = new_group(&mut session, json!([net, path(&ends[0])]), path(&ends[0]), "relative_to_reference");
    let apart = new_group(&mut session, json!([net, path(&ends[0]), path(&ends[1])]), path(&ends[1]), "relative_to_reference");
    let revision = session.revision();
    for group in [&absolute, &relative] {
        let error = tune_to_group(&mut session, track, group, net.clone()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams);
        assert!(error.to_string().contains("also on the longer member"), "{error}");
        assert_eq!(session.revision(), revision, "a refusal changes nothing");
    }
    // The reference of the last group is the other path, which does not use this track.
    tune_to_group(&mut session, track, &apart, path(&ends[0])).unwrap();
    let row = member_row(&mut session, &apart, &path(&ends[0]));
    assert!((row["length_nm"].as_i64().unwrap() - lengths[1]).abs() <= 1_000, "{row:#}");
}

/// Two paths from one driver pad over a shared trunk: A to B and A to C, with no series parts.
/// While both are measured, the default track for A to B is the only track C's path does not
/// list. A loop on C's branch, beyond the trunk, makes C's path ambiguous and lists no route, so
/// every track on the shared net may be C's: the default is refused rather than meandering the
/// trunk C would also lengthen, in the report and in the tuner, with the board unchanged.
#[test]
fn the_default_track_skips_nets_where_a_member_is_not_measured() {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, resistor};
    let (mut session, footprints) = chain_fixture(&[resistor(), resistor(), resistor()], &[((0, "2"), (1, "1")), ((0, "2"), (2, "1"))]);
    let (a_pad, _, a) = netted_pad(&session, &footprints[0]);
    let (b_pad, _, b) = netted_pad(&session, &footprints[1]);
    let (c_pad, _, c) = netted_pad(&session, &footprints[2]);
    let layer = copper_layers(&session)[0];
    let low = a.y_nm + 3_000_000;
    let (corner, junction, knee) = (Point { x_nm: a.x_nm, y_nm: low }, Point { x_nm: b.x_nm, y_nm: low }, Point { x_nm: c.x_nm, y_nm: low });
    for points in [vec![a, corner, junction, b], vec![junction, knee, c]] {
        session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    }
    let track = |session: &Session, start: Point, end: Point| {
        view(session)
            .tracks()
            .iter()
            .find(|track| (track.start, track.end) == (start, end) || (track.start, track.end) == (end, start))
            .map(|track| track.id)
            .expect("the track is routed")
    };
    let (trunk, spur) = (track(&session, corner, junction), track(&session, junction, b));
    let (to_b, to_c) = (path(&(a_pad.clone(), b_pad)), path(&(a_pad, c_pad)));
    let created = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"FANOUT","members":[to_b,to_c],
            "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    let group = created["matching_group"]["id"].clone();
    let row = member_row(&mut session, &group, &to_b);
    assert_eq!(member_row(&mut session, &group, &to_c)["status"], "measured");
    assert_eq!(row["tuning"]["track"], json!(spur), "the trunk is on both paths, so only the spur to B is B's alone: {row:#}");

    // A second route from the junction to C's branch: C's length is no longer unique.
    let below = low + 3_000_000;
    let points = [junction, Point { x_nm: b.x_nm, y_nm: below }, Point { x_nm: c.x_nm, y_nm: below }, knee];
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    let other = member_row(&mut session, &group, &to_c);
    assert_eq!(other["status"], "ambiguous", "{other:#}");
    let row = member_row(&mut session, &group, &to_b);
    assert_eq!(row["status"], "measured", "the loop hangs off B's path as a stub: {row:#}");
    assert_eq!(row["tuning"]["track"], Value::Null, "the trunk {trunk} may be on C's route: {row:#}");
    let reason = row["tuning"]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("without a measured route are skipped"), "{reason}");

    let revision = session.revision();
    let error = session
        .execute(crate::TUNE_TRACK_LENGTH, &json!({"expected_revision":revision,"group":group,"member":to_b,"amplitude_max_nm":3_000_000}))
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
    assert!(error.to_string().contains("no segment to tune by default"), "{error}");
    assert_eq!(session.revision(), revision, "a refusal changes nothing");
}

/// A to B on one net shares its trunk with a path from A to C through a series resistor. While
/// both are measured, B's default track is the spur only B uses. A second resistor connected in
/// parallel with the first leaves C's path with two possible chains and no segments; any chain
/// starts on A's net, so the trunk may still be on C's route and no track of that net is the
/// default.
#[test]
fn the_default_track_skips_the_nets_of_a_member_whose_chain_is_ambiguous() {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, pad_on, resistor, route_u};
    let links = [((0, "2"), (1, "1")), ((0, "2"), (2, "1")), ((2, "2"), (3, "1"))];
    let (mut session, footprints) = chain_fixture(&vec![resistor(); 5], &links);
    let (a_pad, source, a) = netted_pad(&session, &footprints[0]);
    let (b_pad, _, b) = netted_pad(&session, &footprints[1]);
    let (c_pad, load, c) = netted_pad(&session, &footprints[3]);
    let (_, entry) = pad_on(&session, &footprints[2], source);
    let (_, exit) = pad_on(&session, &footprints[2], load);
    let layer = copper_layers(&session)[0];
    let low = a.y_nm + 3_000_000;
    let (corner, junction, knee) = (Point { x_nm: a.x_nm, y_nm: low }, Point { x_nm: b.x_nm, y_nm: low }, Point { x_nm: entry.x_nm, y_nm: low });
    for points in [vec![a, corner, junction, b], vec![junction, knee, entry]] {
        session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    }
    route_u(&mut session, exit, c, -3_000_000);
    let track = |session: &Session, start: Point, end: Point| {
        view(session)
            .tracks()
            .iter()
            .find(|track| (track.start, track.end) == (start, end) || (track.start, track.end) == (end, start))
            .map(|track| track.id)
            .expect("the track is routed")
    };
    let (trunk, spur) = (track(&session, corner, junction), track(&session, junction, b));
    let (to_b, to_c) = (path(&(a_pad.clone(), b_pad)), path(&(a_pad, c_pad)));
    let created = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"FANOUT","members":[to_b,to_c],
            "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    let group = created["matching_group"]["id"].clone();
    let other = member_row(&mut session, &group, &to_c);
    assert_eq!(other["status"], "measured", "{other:#}");
    let row = member_row(&mut session, &group, &to_b);
    assert_eq!(row["tuning"]["track"], json!(spur), "the trunk is on both paths: {row:#}");

    // The fifth resistor in parallel with the third gives C's path two chains.
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for (from, to) in [((0, "2"), (4, "1")), ((2, "2"), (4, "2"))] {
        let params = json!({"from":{"symbol":symbols[from.0],"terminal":from.1},"to":{"symbol":symbols[to.0],"terminal":to.1},
            "expected_revision":session.revision()});
        session.apply(CONNECT_PINS, &params).unwrap();
    }
    crate::board::drc::short_tests::accept_update(&mut session);
    let other = member_row(&mut session, &group, &to_c);
    assert_eq!(other["status"], "ambiguous", "{other:#}");
    assert_eq!(other["segments"], json!([]), "no chain is chosen: {other:#}");
    let row = member_row(&mut session, &group, &to_b);
    assert_eq!(row["status"], "measured", "{row:#}");
    assert_ne!(row["tuning"]["track"], json!(trunk), "{row:#}");
    assert_eq!(row["tuning"]["track"], Value::Null, "every track of the source net may be on C's route: {row:#}");
    let reason = row["tuning"]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("without a measured route are skipped"), "{reason}");
}

/// A group request is checked in order: membership, the member's measurement, then the group
/// target. A member outside the group, an unmeasured member and a group without a known target
/// each get their own refusal, and an unmeasured member is named before the unknown target it
/// causes. The catalog checks `amplitude_max_nm` first, so every request here carries one.
#[test]
fn tuning_toward_a_group_checks_the_member_before_the_target() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    let group = json!(create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":100_000})));
    let (routed, unrouted) = (json!({"kind":"net","net":nets[0].net}), json!({"kind":"net","net":nets[1].net}));
    let track = tracks_above(&session, nets[0].ends[0].y_nm)[0];
    let revision = session.revision();
    let tune = |session: &mut Session, track: Uuid, member: &Value| {
        let params = json!({"expected_revision":session.revision(),"track":track,"group":group,"member":member,"amplitude_max_nm":3_000_000});
        session.execute(crate::TUNE_TRACK_LENGTH, &params).unwrap_err().to_string()
    };

    let stranger = json!({"kind":"net","net":Uuid::from_u128(8)});
    assert!(tune(&mut session, track, &stranger).contains("is not in matching group"));
    let error = tune(&mut session, track, &unrouted);
    assert!(error.contains("the member's length is not_connected"), "the member is named before the target: {error}");
    let error = tune(&mut session, track, &routed);
    let name = session.project().unwrap().matching_groups().iter().find(|row| json!(row.id) == group).unwrap().name.clone();
    assert!(error.contains(&format!("matching group {name} has no target length: net ")), "the group is named: {error}");
    assert!(error.contains("is not measured (no routed copper joins the two pads), so the longest member"), "the member and reason: {error}");

    // With both members routed the target is known; a member already within tolerance is
    // refused as such.
    route(&mut session, &nets[1], 4_500_000);
    let long_track = tracks_above(&session, nets[1].ends[0].y_nm)[1];
    let error = tune(&mut session, long_track, &unrouted);
    assert!(error.contains("already within the group's 100000 nm tolerance"), "{error}");
    assert_eq!(session.revision(), revision + 1, "only the second route changed the board");
}

/// `pcb.tune_track_length` refuses a pair member with the board unchanged and points at the pair
/// tuner: meandering one side alone would add skew and only half its length to the pair's mean.
#[test]
fn tuning_one_track_toward_a_pair_member_is_refused() {
    let (mut session, nets) = pad_nets(3);
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 3_000_000);
    route(&mut session, &nets[2], 4_500_000);
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    let pair_member = json!({"kind":"pair","pair":pair});
    let reply = session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"CSI","members":[{"kind":"net","net":nets[2].net},pair_member],
            "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    let group = reply["matching_group"]["id"].clone();
    let track = tracks_above(&session, nets[0].ends[0].y_nm)[0];
    let revision = session.revision();
    let error = tune_to_group(&mut session, track, &group, pair_member).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
    assert!(error.to_string().contains("pcb.tune_pair_length"), "{error}");
    assert_eq!(session.revision(), revision, "a refusal changes nothing");
}

/// Adding paths chooses their series chains without reading copper, whatever the number of paths;
/// the report is what prepares it, and it finds the same chains.
#[test]
fn adding_path_members_reads_no_copper() {
    use crate::board::power::voltage_drop::graph::PREPARED;
    let (mut session, ends, _) = two_paths(0);
    let prepared = PREPARED.get();
    let mut params = json!({"expected_revision":session.revision(),"name":"RGMII TX","members":[path(&ends[0]),path(&ends[1])],
        "tolerance":{"kind":"absolute","length_nm":1_000_000}});
    let group = session.execute(CREATE, &params).unwrap()["matching_group"]["id"].clone();
    params["group"] = group.clone();
    params["expected_revision"] = json!(session.revision());
    params["members"] = json!([path(&ends[0]), path(&(ends[1].1.clone(), ends[1].0.clone()))]);
    session.execute(crate::board::matching_groups::UPDATE, &params).unwrap();
    params["expected_revision"] = json!(session.revision());
    params["members"][1] = json!({"kind":"path","from":ends[0].0,"to":ends[1].1});
    let error = session.execute(crate::board::matching_groups::UPDATE, &params).unwrap_err();
    assert_eq!(error.details()["reason"], "no_series_chain");
    assert!(error.to_string().contains("no chain of two-pad series parts joins net"), "{error}");
    assert_eq!(PREPARED.get(), prepared, "an edit must not prepare board copper");

    let report = session.execute(REPORT, &json!({"group":group})).unwrap();
    assert_eq!(PREPARED.get(), prepared + 1);
    assert_eq!(report["matching_group_report"]["groups"][0]["status"], "pass");
}

/// Removing a footprint a path ends at keeps the group and its member. The report names the path
/// as unavailable, and the board still saves and reopens.
#[test]
fn a_path_member_outlives_its_removed_footprint() {
    use crate::persistence::{decode_documents, encode_documents};
    let (mut session, ends, _) = two_paths(0);
    let params = json!({"expected_revision":session.revision(),"name":"RGMII TX","members":[path(&ends[0]),path(&ends[1])],
        "tolerance":{"kind":"absolute","length_nm":1_000_000}});
    let group = session.execute(CREATE, &params).unwrap()["matching_group"]["id"].clone();
    let items = json!({"footprints":[ends[0].0["footprint"]]});
    session.execute(crate::board::clipboard::DELETE, &json!({"items":items,"expected_revision":session.revision()})).unwrap();

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    for s in [&mut session, &mut reopened] {
        let reply = s.execute(REPORT, &json!({"group":group})).unwrap();
        let evaluated = &reply["matching_group_report"]["groups"][0];
        assert_eq!(evaluated["status"], "incomplete", "{evaluated:#}");
        let rows = evaluated["members"].as_array().unwrap();
        let row = |ends: &(Value, Value)| rows.iter().find(|row| row["member"] == path(ends)).expect("every member is reported");
        let lost = row(&ends[0]);
        assert_eq!(lost["status"], "unavailable", "{lost:#}");
        assert!(!lost["reasons"].as_array().unwrap().is_empty());
        assert_eq!(row(&ends[1])["status"], "measured");
    }
}

/// Straightening leaves the nets of a group's signal path alone on both sides of its series part.
#[test]
fn straightening_leaves_length_matched_paths_alone() {
    let (mut session, ends, _) = two_paths(0);
    let params = json!({"expected_revision":session.revision(),"name":"TX","members":[path(&ends[0]),path(&ends[1])],
        "reference":null,"tolerance":{"kind":"absolute","length_nm":1_000_000}});
    let tracks: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
    let straighten = |session: &mut Session| {
        let params = json!({"tracks":tracks,"dry_run":true,"expected_revision":session.revision()});
        session.execute(crate::STRAIGHTEN_TRACKS, &params).unwrap()["straighten_tracks"].clone()
    };
    assert_eq!(straighten(&mut session)["changed"], true, "the U-shaped routes are detours without a group");
    session.execute(CREATE, &params).unwrap();
    let report = straighten(&mut session);
    assert_eq!(report["changed"], false);
    assert_eq!(report["skipped"], json!([{"reason":"length_matched","tracks":tracks}]));
}

/// Without an end part or a series part the path's nets are unknown, so nothing is straightened and
/// the refusal names the group. Removing the group lifts it.
#[test]
fn straightening_is_refused_while_a_matched_path_is_broken() {
    for middle in [false, true] {
        let (mut session, ends, _) = two_paths(0);
        let params = json!({"expected_revision":session.revision(),"name":"TX","members":[path(&ends[0]),path(&ends[1])],
            "reference":null,"tolerance":{"kind":"absolute","length_nm":1_000_000}});
        let group = session.execute(CREATE, &params).unwrap()["matching_group"]["id"].clone();
        let end_parts: Vec<_> = ends.iter().flat_map(|(from, to)| [from["footprint"].clone(), to["footprint"].clone()]).collect();
        let lost = if middle {
            view(&session).footprints().map(|footprint| json!(footprint.id)).find(|id| !end_parts.contains(id)).unwrap()
        } else {
            end_parts[0].clone()
        };
        session.execute(crate::board::clipboard::DELETE, &json!({"items":{"footprints":[lost]},"expected_revision":session.revision()})).unwrap();
        let tracks: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
        let straighten = |session: &mut Session| {
            let params = json!({"tracks":tracks,"dry_run":true,"expected_revision":session.revision()});
            session.execute(crate::STRAIGHTEN_TRACKS, &params)
        };
        let error = straighten(&mut session).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Unavailable, "{error}");
        assert!(error.to_string().contains("Matching group TX"), "{error}");
        session.execute(REMOVE, &json!({"group":group,"expected_revision":session.revision()})).unwrap();
        straighten(&mut session).unwrap();
    }
}

/// A path that can no longer be followed, because two parts in parallel both lead on, still
/// protects the copper between its parts.
#[test]
fn straightening_leaves_an_ambiguous_path_alone() {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, pad_on, resistor, route_u};
    let links = [((0, "2"), (1, "1")), ((1, "2"), (2, "1")), ((2, "2"), (3, "1")), ((5, "2"), (6, "1"))];
    let (mut session, footprints) = chain_fixture(&vec![resistor(); 7], &links);
    let pad = |index: usize| netted_pad(&session, &footprints[index]);
    let ends = (pad(0).0, pad(3).0);
    let other = (pad(5).0, pad(6).0);
    let last = pad(3).1;
    let third = view(&session).footprints().find(|footprint| footprint.id == footprints[2]).unwrap();
    let middle = third.pads.iter().filter_map(|pad| pad.net_membership).find(|&net| net != last).unwrap();
    let (from, to) = (pad_on(&session, &footprints[1], middle).1, pad_on(&session, &footprints[2], middle).1);
    route_u(&mut session, from, to, 3_000_000);
    let tracks: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
    let straighten = |session: &mut Session| {
        let params = json!({"tracks":tracks,"dry_run":true,"expected_revision":session.revision()});
        session.execute(crate::STRAIGHTEN_TRACKS, &params).unwrap()["straighten_tracks"].clone()
    };
    assert_eq!(straighten(&mut session)["changed"], true);
    let create = |session: &mut Session, name: &str| {
        let params = json!({"expected_revision":session.revision(),"name":name,"members":[path(&ends),path(&other)],
            "reference":null,"tolerance":{"kind":"absolute","length_nm":1_000_000}});
        session.execute(CREATE, &params)
    };
    create(&mut session, "TX").unwrap();
    let skipped = json!([{"reason":"length_matched","tracks":tracks}]);
    assert_eq!(straighten(&mut session)["skipped"], skipped);

    // A part in parallel with the second one gives the pair two possible chains.
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for (from, to) in [((0, "2"), (4, "1")), ((1, "2"), (4, "2"))] {
        let params = json!({"from":{"symbol":symbols[from.0],"terminal":from.1},"to":{"symbol":symbols[to.0],"terminal":to.1},
            "expected_revision":session.revision()});
        session.apply(CONNECT_PINS, &params).unwrap();
    }
    crate::board::drc::short_tests::accept_update(&mut session);
    let error = create(&mut session, "RX").unwrap_err().to_string();
    assert!(error.contains("more than one chain"), "{error}");
    assert_eq!(straighten(&mut session)["skipped"], skipped);
}

#[test]
fn reassigned_pair_cannot_pass_by_counting_the_same_net_twice() {
    use crate::persistence::{decode_documents, encode_documents};
    let (mut session, nets) = pad_nets(3);
    for net in &nets {
        route(&mut session, net, 3_000_000);
    }
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"USB",
        "members":[{"kind":"net","net":nets[2].net},{"kind":"pair","pair":pair}],
        "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    let report = |s: &mut Session| s.execute(REPORT, &json!({})).unwrap()["matching_group_report"]["groups"][0].clone();
    assert_eq!(report(&mut session)["status"], "pass");
    let update = |s: &mut Session, negative: Uuid| {
        s.apply(
            crate::nets::UPDATE_PAIR,
            &json!({"expected_revision":s.revision(),"name":"USB_D","pair":pair,"positive":nets[0].net,"negative":negative}),
        )
        .unwrap()
    };
    update(&mut session, nets[2].net);
    let invalid = report(&mut session);
    assert_eq!(invalid["membership_error"], "pair_net_in_group");
    assert_eq!(invalid["status"], "incomplete");
    assert!(invalid["target"]["length_nm"].is_null());
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(report(&mut reopened), invalid);
    update(&mut reopened, nets[1].net);
    assert_eq!(report(&mut reopened)["status"], "pass");
}

// Design check findings. They are read from the same evaluation as the report above.

/// A board whose one matching group gives each kind of matching group finding once: a net
/// 1.5 mm longer than its reference against a 1 mm tolerance (length), a pair whose sides
/// differ by 0.6 mm against a 0.2 mm skew limit (pair skew), and an unrouted net (unchecked).
/// The design check's schema fixtures read it.
pub(crate) fn report_board() -> Session {
    let (mut session, nets) = pad_nets(5);
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 3_750_000);
    route(&mut session, &nets[2], 3_000_000);
    route(&mut session, &nets[3], 3_300_000);
    let pair = make_pair(&mut session, nets[2].net, nets[3].net);
    session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"DDR",
            "members":[{"kind":"net","net":nets[0].net},{"kind":"net","net":nets[1].net},{"kind":"pair","pair":pair},{"kind":"net","net":nets[4].net}],
            "reference":{"kind":"net","net":nets[0].net},"tolerance":{"kind":"relative_to_reference","length_nm":1_000_000},
            "max_pair_skew_nm":200_000}),
        )
        .unwrap();
    session
}

/// The matching group findings of a design check report, in report order.
fn matching_findings(report: &Value) -> Vec<Value> {
    report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["kind"].as_str().is_some_and(|kind| kind.starts_with("matching_group_")))
        .cloned()
        .collect()
}

/// A length in millimetres as the findings print it.
fn mm(nm: i64) -> String {
    format!("{:.3} mm", nm as f64 / 1e6)
}

/// A member further from the reference than the tolerance is one design check finding that
/// names the group, the member, its length, the target, the deviation and the tolerance, at one
/// of the member's pads. The report fails the same member. The editor's resumable check lists
/// the same findings as `pcb.check_design`.
#[test]
fn design_check_reports_a_member_outside_tolerance() {
    let (mut session, nets) = two_nets();
    let reference = route(&mut session, &nets[0], 3_000_000);
    let long = route(&mut session, &nets[1], 4_500_000);
    let group = create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), json!({"kind":"relative_to_reference","length_nm":1_000_000}));
    let deviation = long - reference;
    assert!(deviation > 1_000_000);

    let reply = session.execute(crate::board::drc::CHECK_DESIGN, &json!({})).unwrap();
    let report = &reply["design_check"];
    let found = matching_findings(report);
    assert_eq!(found.len(), 1, "{found:#?}");
    let finding = &found[0];
    assert_eq!(finding["kind"], "matching_group_length");
    assert_eq!(finding["measure"], json!({"value":deviation,"limit":1_000_000}));
    assert_eq!(report["counts"]["matching_group_length"], 1);
    let message = finding["message"].as_str().unwrap();
    let parts =
        ["\"RGMII RX\"".to_owned(), "net ".into(), mm(long), format!("+{}", mm(deviation)), mm(reference), "the reference".into(), mm(1_000_000)];
    for part in parts {
        assert!(message.contains(part.as_str()), "{part:?} in {message}");
    }
    let at: Point = serde_json::from_value(finding["at"].clone()).unwrap();
    assert!(nets[1].ends.contains(&at), "the finding points at a pad of the member: {at:?}");
    let items: Vec<&str> = finding["items"].as_array().unwrap().iter().map(|item| item.as_str().unwrap()).collect();
    assert_eq!(items.iter().filter(|item| item.starts_with("footprint-")).count(), 2, "both end pads: {items:?}");
    assert!(items.len() > 2, "the routed tracks follow the pads: {items:?}");

    let evaluated = &session.execute(REPORT, &json!({"group":group})).unwrap()["matching_group_report"]["groups"][0];
    assert_eq!(row(evaluated, nets[1].net)["failures"], json!(["length"]), "the report fails the same member");

    let mut job = session.design_check_job(&json!({})).unwrap();
    let mut steps = 0;
    while !job.step(64) {
        steps += 1;
        assert!(steps < 100_000);
    }
    let editor = json!(job.take_report().unwrap());
    assert_eq!(matching_findings(&editor), found, "the editor's check gives the same findings");
}

/// Two groups may share a name, so each finding also names its group's UUID, which
/// `matching_groups.update` takes: two identical groups give one finding each, told apart only
/// by that UUID.
#[test]
fn matching_group_findings_name_the_group_uuid() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 4_500_000);
    let tolerance = json!({"kind":"relative_to_reference","length_nm":1_000_000});
    let groups = [
        create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), tolerance.clone()),
        create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), tolerance),
    ];

    let found = matching_findings(&session.check_design(&json!({})).unwrap());
    assert_eq!(found.len(), 2, "{found:#?}");
    assert_eq!(found[0]["items"], found[1]["items"], "the findings name the same copper");
    let messages: Vec<&str> = found.iter().map(|finding| finding["message"].as_str().unwrap()).collect();
    for group in groups {
        let prefix = format!("Matching group \"RGMII RX\" (id {group}): ");
        assert_eq!(messages.iter().filter(|message| message.starts_with(&prefix)).count(), 1, "{prefix:?} in {messages:?}");
    }
}

/// The pad centres the design check resolves together for its findings are the ones each
/// placement gives when resolved alone, on a board with an accepted baseline; a pad or a
/// placement that is gone is left out.
#[test]
fn matching_finding_pad_centres_match_single_lookups() {
    use crate::board::matching_groups::findings::pad_centers;
    let (session, _) = two_nets();
    let board = view(&session);
    assert!(session.project().unwrap().board.baseline.is_some(), "the fixture accepts a baseline");
    let footprints: Vec<_> = board.footprints().collect();
    let mut names: std::collections::BTreeSet<String> =
        footprints.iter().flat_map(|footprint| footprint.pads.iter().map(|pad| format!("{}:{}", footprint.id, pad.number))).collect();
    let pads = names.len();
    names.insert("footprint-999999:1".into());
    names.insert(format!("{}:missing", footprints[0].id));

    let centers = pad_centers(board, &names);
    assert_eq!(centers.len(), pads, "{centers:?}");
    for (name, center) in &centers {
        let (footprint, pad) = name.split_once(':').unwrap();
        let alone = board.footprint(footprint).unwrap().pads.into_iter().find(|candidate| candidate.number == pad).unwrap();
        assert_eq!(*center, alone.center, "{name}");
    }
}

/// A group whose members are within tolerance gives no finding. The board copper is prepared
/// once for the groups, and not at all without them.
#[test]
fn design_check_passes_members_within_tolerance() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 3_200_000);
    let prepared = || crate::board::power::voltage_drop::graph::PREPARED.with(std::cell::Cell::get);
    let start = prepared();
    let without = session.check_design(&json!({})).unwrap();
    let baseline = prepared() - start;
    assert!(matching_findings(&without).is_empty());

    create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":1_000_000}));
    let start = prepared();
    let with = session.check_design(&json!({})).unwrap();
    assert_eq!(prepared() - start, baseline + 1, "the groups share one copper preparation");
    assert!(matching_findings(&with).is_empty(), "{:#?}", matching_findings(&with));
    assert_eq!(with["total"], without["total"]);
}

/// A pair member over the group's skew limit is a skew finding with its signed skew and the
/// limit, apart from the length check, which it passes.
#[test]
fn design_check_reports_pair_skew_over_the_limit() {
    let (mut session, nets) = pad_nets(3);
    let positive = route(&mut session, &nets[0], 3_000_000);
    let negative = route(&mut session, &nets[1], 3_300_000);
    route(&mut session, &nets[2], 3_150_000);
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"USB","members":[{"kind":"net","net":nets[2].net},{"kind":"pair","pair":pair}],
            "reference":{"kind":"net","net":nets[2].net},"tolerance":{"kind":"relative_to_reference","length_nm":100_000},
            "max_pair_skew_nm":500_000}),
        )
        .unwrap();

    let found = matching_findings(&session.check_design(&json!({})).unwrap());
    assert_eq!(found.len(), 1, "{found:#?}");
    let finding = &found[0];
    assert_eq!(finding["kind"], "matching_group_pair_skew");
    assert_eq!(finding["measure"], json!({"value":negative - positive,"limit":500_000}));
    let message = finding["message"].as_str().unwrap();
    for part in ["\"USB\"".to_owned(), "pair USB_D".into(), mm(positive - negative), mm(500_000)] {
        assert!(message.contains(part.as_str()), "{part:?} in {message}");
    }
    assert_eq!(finding["items"].as_array().unwrap().iter().filter(|item| item.as_str().unwrap().starts_with("footprint-")).count(), 4);
}

/// An unrouted reference leaves the group without a target: the group and the member are each
/// listed as unchecked with the reason, the routed member gets no verdict, and nothing passes.
#[test]
fn design_check_lists_unmeasured_members_and_unsettled_targets() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[1], 3_000_000);
    create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), json!({"kind":"relative_to_reference","length_nm":1_000_000}));

    let report = session.check_design(&json!({})).unwrap();
    let found = matching_findings(&report);
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found.iter().all(|finding| finding["kind"] == "matching_group_unchecked"), "{found:#?}");
    assert!(found.iter().all(|finding| finding.get("measure").is_none()));
    let messages: Vec<&str> = found.iter().map(|finding| finding["message"].as_str().unwrap()).collect();
    assert!(messages.iter().any(|message| message.contains("its reference net") && message.contains("no target")), "{messages:?}");
    assert!(messages.iter().any(|message| message.contains("is not checked (not connected")), "{messages:?}");
    assert_eq!(report["counts"]["matching_group_unchecked"], 2);
}

/// Unsupported pad counts leave no addresses, but the member's board net names are still known.
#[test]
fn design_check_filters_addressless_net_and_pair_members() {
    let (mut session, nets) = pad_nets(4);
    route(&mut session, &nets[3], 3_000_000);
    let pair = make_pair(&mut session, nets[0].net, nets[1].net);
    session
        .execute(
            CREATE,
            &json!({"expected_revision":session.revision(),"name":"USB","members":[
                {"kind":"net","net":nets[2].net},{"kind":"net","net":nets[3].net},{"kind":"pair","pair":pair}],
                "tolerance":{"kind":"absolute","length_nm":100_000}}),
        )
        .unwrap();
    // Leave one pad on each pair side and on the single net, keeping a measured target.
    let removed: Vec<_> = view(&session)
        .footprints()
        .filter(|f| f.pads.iter().any(|pad| nets[..3].iter().any(|net| net.ends[0] == pad.center)))
        .map(|f| f.id)
        .collect();
    assert_eq!(removed.len(), 3);
    session.execute(crate::board::clipboard::DELETE, &json!({"items":{"footprints":removed},"expected_revision":session.revision()})).unwrap();
    let all = session.check_design(&json!({"kinds":["matching_group_unchecked"]})).unwrap();
    assert_eq!(all["total"], 2, "{all:#}");
    assert_eq!(all["overall"]["counts"]["matching_group_unchecked"], 2);
    assert_eq!(all["overall"]["passed"], false);
    let findings = matching_findings(&all);
    assert!(findings.iter().all(|finding| finding["items"] == json!([]) && finding.get("nets").is_none()));
    for (index, net) in nets.iter().enumerate() {
        let name = crate::board::route_length::measure_two_pad_net(session.project().unwrap(), view(&session), net.net).name.unwrap();
        let params = json!({"kinds":["matching_group_unchecked"],"severities":["warning"],"nets":[name]});
        let report = session.check_design(&params).unwrap();
        assert_eq!(report["overall"], all["overall"]);
        if index == 3 {
            assert_eq!(report["total"], 0);
        } else {
            assert_eq!(report["total"], 1, "{report:#}");
            let label = if index == 2 { format!("net {name}") } else { "pair USB_D".to_owned() };
            let finding = &report["violations"][0];
            assert!(findings.contains(finding) && finding["message"].as_str().unwrap().contains(&label));
        }
        let mut job = session.design_check_job(&params).unwrap();
        while !job.step(64) {}
        assert_eq!(json!(job.take_report().unwrap()), report);
    }
}

/// The findings follow the report's verdicts without copper: with no member measured an
/// absolute group and each member are unchecked; with one member unmeasured only that member
/// is, and measured members still waiting on it give no finding; a proven mismatch is a length
/// finding even while another member is unmeasured.
#[test]
fn findings_follow_the_report_verdicts() {
    use crate::board::drc::Kind::{MatchingGroupLength as Length, MatchingGroupUnchecked as Unchecked};
    use crate::board::matching_groups::findings::group_findings;
    let nets = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
    let length = |length_nm: Option<i64>| MemberLength {
        name: Some("N".into()),
        status: if length_nm.is_some() { "measured" } else { "not_connected" },
        reasons: if length_nm.is_some() { Vec::new() } else { vec!["the pads are not joined".into()] },
        pads: Vec::new(),
        length_nm,
        with_vias_nm: length_nm,
        stubs: 0,
        series_parts: Vec::new(),
        objects: Vec::new(),
        objects_complete: false,
        nets: Vec::new(),
        pair: None,
        segments: Vec::new(),
        faults: Vec::new(),
    };
    let group = MatchingGroup {
        id: Uuid::from_u128(9),
        name: "lane".into(),
        members: nets.iter().map(|net| Member::Net { net: *net }).collect(),
        reference: None,
        tolerance: Tolerance::Absolute { length_nm: 100 },
        max_pair_skew_nm: None,
    };
    let findings = |lengths: [Option<i64>; 3]| {
        let lengths: BTreeMap<Member, MemberLength> = nets.iter().zip(lengths).map(|(net, nm)| (Member::Net { net: *net }, length(nm))).collect();
        let row = evaluate(&group, &lengths, &Default::default());
        let mut found = Vec::new();
        group_findings(&group, &row, &lengths, &|_: &str| -> Option<Point> { None }, &mut |finding: crate::board::drc::Violation| {
            found.push(finding)
        });
        found
    };
    let kinds = |found: &Vec<crate::board::drc::Violation>| found.iter().map(|finding| finding.kind).collect::<Vec<_>>();

    let none = findings([None, None, None]);
    assert_eq!(kinds(&none), [Unchecked; 4]);
    assert!(none[0].message.contains("no member is measured"), "{}", none[0].message);
    assert!(none[0].message.starts_with("Matching group \"lane\" (id 00000000-0000-0000-0000-000000000009) is not checked"), "{}", none[0].message);
    assert!(none[1].message.contains("not connected: the pads are not joined"), "{}", none[1].message);

    assert_eq!(kinds(&findings([Some(1_000), Some(1_050), None])), [Unchecked]);
    let proven = findings([Some(1_000), Some(1_200), None]);
    assert_eq!(kinds(&proven), [Length, Unchecked]);
    assert_eq!(proven[0].measure.map(|measure| (measure.value, measure.limit)), Some((200, 100)));
    assert!(findings([Some(1_000), Some(1_050), Some(1_100)]).is_empty());
}

/// Route a net along the same three legs as [`route`], up by `rise`, across and down, as at
/// least `pieces` collinear tracks of about equal length plus a 2 mm lead track at each pad,
/// added in as many commands as the path point limit needs. The leads start at the pad
/// centres as [`route`]'s tracks do and end well outside the 0.6 mm pad lands, so no piece
/// end lies inside a land; each piece starts where the previous one ended and none doubles
/// back. Returns the routed length.
fn route_in_pieces(session: &mut Session, net: &PadNet, rise: i64, pieces: i64) -> i64 {
    const LEAD: i64 = 2_000_000;
    assert!(rise > 2 * LEAD, "the leads fit inside the rise");
    let layer = copper_layers(session)[0];
    let [a, b] = net.ends;
    let top = a.y_nm.min(b.y_nm) - rise;
    let corners = [
        Point { x_nm: a.x_nm, y_nm: a.y_nm - LEAD },
        Point { x_nm: a.x_nm, y_nm: top },
        Point { x_nm: b.x_nm, y_nm: top },
        Point { x_nm: b.x_nm, y_nm: b.y_nm - LEAD },
    ];
    let leg = |from: Point, to: Point| (to.x_nm - from.x_nm).abs() + (to.y_nm - from.y_nm).abs();
    let middle: i64 = corners.windows(2).map(|pair| leg(pair[0], pair[1])).sum();
    let mut points = vec![a, corners[0]];
    for pair in corners.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let count = ((pieces * leg(from, to) + middle - 1) / middle).max(1);
        for step in 1..=count {
            points.push(Point { x_nm: from.x_nm + (to.x_nm - from.x_nm) * step / count, y_nm: from.y_nm + (to.y_nm - from.y_nm) * step / count });
        }
    }
    points.push(b);
    let mut start = 0;
    while start + 1 < points.len() {
        let end = (start + crate::board::track::MAX_PATH_POINTS - 1).min(points.len() - 1);
        session
            .apply(ADD_TRACKS, &json!({"layer":layer,"points":&points[start..=end],"width_nm":200_000,"expected_revision":session.revision()}))
            .unwrap();
        start = end;
    }
    middle + 2 * LEAD
}

/// A design check page can end on a matching group finding whatever the length of its route:
/// the `next` cursor stays within `MAX_CURSOR_LEN` for a member routed as more than 400 tracks
/// and for one routed as about ten, and the page after it lists exactly the rest of the
/// findings, not stale, from both `pcb.check_design` and the editor's resumable check. An
/// unrouted member keeps an unchecked finding after both length findings, so neither is last.
#[test]
fn design_check_pages_after_matching_findings_of_long_and_short_routes() {
    let (mut session, nets) = pad_nets(4);
    route(&mut session, &nets[0], 3_000_000);
    // About 200 mm in 400 pieces keeps each track 0.5 mm long, more than twice its width.
    route_in_pieces(&mut session, &nets[1], 100_000_000, 400);
    route_in_pieces(&mut session, &nets[2], 10_000_000, 8);
    let members: Vec<Uuid> = nets.iter().map(|net| net.net).collect();
    create(&mut session, &members, Some(nets[0].net), json!({"kind":"relative_to_reference","length_nm":1_000_000}));

    let full = session.check_design(&json!({})).unwrap();
    let violations = full["violations"].as_array().unwrap();
    assert_eq!(full["total"].as_u64(), Some(violations.len() as u64), "one page holds every finding");
    let lengths: Vec<usize> =
        violations.iter().enumerate().filter(|(_, finding)| finding["kind"] == "matching_group_length").map(|(index, _)| index).collect();
    assert_eq!(lengths.len(), 2, "{:#?}", matching_findings(&full));
    assert_eq!(full["counts"]["matching_group_unchecked"], 1, "{:#?}", matching_findings(&full));
    let sizes: Vec<usize> = lengths.iter().map(|&index| violations[index]["items"].as_array().unwrap().len()).collect();
    assert!(sizes.iter().any(|&size| size > 400), "a long route's finding lists its tracks: {sizes:?}");
    assert!(sizes.iter().any(|&size| size < 20), "a short route's finding is short: {sizes:?}");

    for index in lengths {
        let first = session.check_design(&json!({"limit":index + 1})).unwrap();
        assert_eq!(first["violations"].as_array().unwrap().last(), Some(&violations[index]), "the page ends on the matching finding");
        let cursor = first["next"].as_str().expect("findings remain after it");
        assert!(cursor.len() <= crate::board::drc::MAX_CURSOR_LEN, "cursor of {} bytes", cursor.len());
        let params = json!({"after":cursor,"fingerprint":first["fingerprint"]});
        let next = session.check_design(&params).unwrap();
        assert_eq!(next["stale"], false, "the cursor's finding is found again: {next:#}");
        assert_eq!(next["violations"].as_array().unwrap().as_slice(), &violations[index + 1..]);

        let mut job = session.design_check_job(&params).unwrap();
        let mut steps = 0;
        while !job.step(64) {
            steps += 1;
            assert!(steps < 100_000);
        }
        assert_eq!(json!(job.take_report().unwrap()), next, "the editor's check lists the same page");
    }
}

/// The editor's resumable check measures matching groups against the zone fill it captured,
/// as its zone and connectivity phases do. A same-net zone outline covers one member's track
/// but its minimum island area removes all of its fill, so the completed fill leaves the
/// member measured while the outline alone would not. A peer that removes the pours after the
/// zone phase changes what a new check finds, but not the running check.
#[test]
fn design_check_measures_against_its_captured_fill() {
    use crate::board::zones::Options;
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 3_000_000);
    route(&mut session, &nets[1], 3_000_000);
    let [a, b] = nets[0].ends;
    let (x, y) = ((a.x_nm + b.x_nm) / 2, a.y_nm.min(b.y_nm) - 3_000_000);
    let layer = copper_layers(&session)[0];
    let board = view(&session).target.board;
    let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"board":board,"layer":edge,"points":[
                {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":40_000_000,"y_nm":-20_000_000},
                {"x_nm":40_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    // The 2 mm square outline encloses 4 mm², so a 5 mm² limit removes all of its fill.
    let options = Options { min_island_area_nm2: 5_000_000_000_000, ..Options::default() };
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"net":nets[0].net,"options":options,"points":[
                {"x_nm":x - 1_000_000,"y_nm":y - 1_000_000},{"x_nm":x + 1_000_000,"y_nm":y - 1_000_000},
                {"x_nm":x + 1_000_000,"y_nm":y + 1_000_000},{"x_nm":x - 1_000_000,"y_nm":y + 1_000_000}],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    create(&mut session, &[nets[0].net, nets[1].net], None, json!({"kind":"absolute","length_nm":1_000_000}));
    session.apply(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert!(view(&session).completed_zone_fill().is_some(), "the refill completed");
    let filled = session.check_design(&json!({})).unwrap();
    assert!(matching_findings(&filled).is_empty(), "the completed fill leaves the member clear: {:#?}", matching_findings(&filled));

    let mut job = session.design_check_job(&json!({})).unwrap();
    while job.phase() <= 4 {
        assert!(!job.step(64), "the check does not finish in its zone phase");
    }
    let mut peer = Session::default();
    peer.open_snapshot(session.snapshot().unwrap());
    peer.execute(crate::UNFILL_ZONES, &json!({})).unwrap();
    assert!(view(&session).completed_zone_fill().is_none(), "the peer removed the pours");
    let removed = matching_findings(&session.check_design(&json!({})).unwrap());
    assert_eq!(removed.len(), 1, "a new check reads the outline: {removed:#?}");
    assert_eq!(removed[0]["kind"], "matching_group_unchecked");

    let mut steps = 0;
    while !job.step(64) {
        steps += 1;
        assert!(steps < 100_000);
    }
    let editor = json!(job.take_report().unwrap());
    assert_eq!(matching_findings(&editor), matching_findings(&filled), "the running check keeps its captured fill");
}

/// The editor's resumable check prepares the matching group copper in one step and then
/// measures a bounded batch of members per step, so one poll does not measure every member.
/// With the smallest budget each of the board's four distinct members takes its own step, and
/// the report is the same as `pcb.check_design`'s, with each kind of matching group finding.
#[test]
fn design_check_job_measures_matching_groups_across_steps() {
    let session = report_board();
    let expected = session.check_design(&json!({})).unwrap();
    let kinds: Vec<Value> = matching_findings(&expected).iter().map(|finding| finding["kind"].clone()).collect();
    assert_eq!(kinds, ["matching_group_length", "matching_group_pair_skew", "matching_group_unchecked"], "{expected:#}");

    let mut job = session.design_check_job(&json!({})).unwrap();
    while job.phase() < 14 {
        assert!(!job.step(1));
    }
    let mut steps = 0;
    while !job.step(1) {
        steps += 1;
        assert_eq!(job.phase(), 14, "the matching group phase yields without finishing");
        assert!(steps < 100, "the phase ends");
    }
    assert!(steps >= 4, "one step prepares the copper and each member but the last yields: {steps}");
    assert_eq!(json!(job.take_report().unwrap()), expected);
}

/// An unmeasured matching group member leaves only the matching group checks incomplete. A
/// waiver of another kind whose finding is gone stays `resolved` while the group lists an
/// unchecked member, in `pcb.check_design` and the editor's resumable check, also on a page
/// that ends before the unchecked finding.
#[test]
fn unchecked_matching_group_does_not_reopen_other_waivers() {
    let (mut session, nets) = two_nets();
    crate::board::drc::tests::outline_square(&mut session, -10, -10, 50);
    route(&mut session, &nets[0], 3_000_000);
    let at = Point { x_nm: 5_000_000, y_nm: 20_000_000 };
    session.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":450_000,"expected_revision":session.revision()})).unwrap();
    let via = view(&session).vias().iter().find(|via| via.at == at).unwrap().id.to_string();
    let check = |session: &Session, params: Value| {
        let report = session.check_design(&params).unwrap();
        let mut job = session.design_check_job(&params).unwrap();
        while !job.step(64) {}
        assert_eq!(json!(job.take_report().unwrap()), report, "the editor's check agrees");
        report
    };
    let first = check(&session, json!({}));
    let ring = first["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|finding| finding["kind"] == "annular_ring" && finding["items"] == json!([via]))
        .unwrap_or_else(|| panic!("the via's ring is below the rule: {first:#}"))
        .clone();
    let board = view(&session).target.board;
    session
        .apply(
            crate::board::drc::waivers::WAIVE_FINDING,
            &json!({"board":board,"finding":ring,"reason":"Reviewed","expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(crate::SET_VIA_SIZE, &json!({"vias":[via],"via_diameter_nm":1_000_000,"via_drill_nm":450_000,"expected_revision":session.revision()}))
        .unwrap();
    let status = |report: &Value| report["stale_waivers"][0]["status"].clone();
    let resolved = check(&session, json!({}));
    assert_eq!(status(&resolved), "resolved", "every check ran: {resolved:#}");

    create(&mut session, &[nets[0].net, nets[1].net], Some(nets[0].net), json!({"kind":"relative_to_reference","length_nm":1_000_000}));
    for params in [json!({}), json!({"limit":1})] {
        let report = check(&session, params);
        assert_eq!(report["counts"]["matching_group_unchecked"], 1, "{report:#}");
        assert_eq!(status(&report), "resolved", "{report:#}");
    }
}
