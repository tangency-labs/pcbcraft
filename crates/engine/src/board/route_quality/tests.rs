//! Route-quality findings through the shared command path. All copper enters
//! through the ordinary board commands on the three-resistor routed fixture.

use super::ROUTE_QUALITY;
use crate::{
    ADD_TRACKS, ADD_VIA, Session,
    board::{
        power::resolve_net_membership,
        track::tests::{copper_layers, routed_fixture, view},
    },
    nets::{ClassTarget, State},
    schematic::Point,
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Shorthand for a point in nanometres.
fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Add one straight polyline on a layer and return the new track IDs in path order.
fn route(session: &mut Session, layer: Uuid, points: &[Point]) -> Vec<Uuid> {
    let before: Vec<Uuid> = view(session).tracks().iter().map(|track| track.id).collect();
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    let added: Vec<_> = view(session).tracks().iter().filter(|track| !before.contains(&track.id)).cloned().collect();
    // Order the new segments along the polyline.
    points
        .windows(2)
        .map(|pair| {
            added.iter().find(|track| (track.start, track.end) == (pair[0], pair[1]) || (track.start, track.end) == (pair[1], pair[0])).unwrap().id
        })
        .collect()
}

/// Add a via and return its ID.
fn via(session: &mut Session, at: Point) -> Uuid {
    let before: Vec<Uuid> = view(session).vias().iter().map(|via| via.id).collect();
    session.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    view(session).vias().iter().find(|via| !before.contains(&via.id)).unwrap().id
}

/// The fixture's nets as (persistent target, pad centres sorted along x), the
/// three-pad net first and the two-pad net second.
fn nets(session: &Session) -> [(Value, Vec<Point>); 2] {
    let mut by_net: std::collections::BTreeMap<usize, Vec<Point>> = std::collections::BTreeMap::new();
    for footprint in view(session).footprints() {
        for pad in footprint.pads {
            if let Some(membership) = pad.net_membership {
                by_net.entry(membership).or_default().push(pad.center);
            }
        }
    }
    let project = session.project().unwrap();
    let target = |membership: usize| {
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .map(|record| json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id}))
            .find(|target| matches!(resolve_net_membership(project, view(session), &ClassTarget::parse(target).unwrap()), Ok((resolved, _)) if resolved == membership))
            .unwrap()
    };
    let mut rows: Vec<(Value, Vec<Point>)> = by_net
        .into_iter()
        .map(|(membership, mut pads)| {
            pads.sort_by_key(|pad| pad.x_nm);
            (target(membership), pads)
        })
        .collect();
    rows.sort_by_key(|(_, pads)| std::cmp::Reverse(pads.len()));
    assert_eq!(rows.iter().map(|(_, pads)| pads.len()).collect::<Vec<_>>(), vec![3, 2]);
    [rows.remove(0), rows.remove(0)]
}

/// Run the report.
fn report(session: &mut Session, params: Value) -> Value {
    session.execute(ROUTE_QUALITY, &params).unwrap()["route_quality"].clone()
}

/// The two-pad net routed cleanly: 45° shoulders below the pad row and a
/// straight run. Returns its tracks.
fn route_clean(session: &mut Session, front: Uuid, pads: &[Point]) -> Vec<Uuid> {
    let (b0, b1) = (pads[0], pads[1]);
    route(session, front, &[b0, at(b0.x_nm + 1_500_000, b0.y_nm + 1_500_000), at(b1.x_nm - 1_500_000, b1.y_nm + 1_500_000), b1])
}

/// IDs as JSON strings, sorted, for set comparison.
fn sorted(ids: impl IntoIterator<Item = Uuid>) -> Vec<String> {
    let mut ids: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
    ids.sort();
    ids
}

/// The items of a finding, sorted.
fn items(finding: &Value) -> Vec<String> {
    let mut ids: Vec<String> = finding["items"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect();
    ids.sort();
    ids
}

/// One clean net and one net with a dangling stub, a via pair hopping to the
/// back, a loop and a 30° corner. Each finding is reported exactly once with
/// its objects and location; the clean net reports none. The report is
/// read-only and repeatable, and the net, region and limit filters bound it.
#[test]
fn reports_each_problem_once_and_nothing_on_a_clean_net() {
    let mut session = routed_fixture();
    let layers = copper_layers(&session);
    let (front, back) = (layers[0], layers[1]);
    let [(problem_target, a), (clean_target, b)] = nets(&session);
    let clean = route_clean(&mut session, front, &b);

    // The problem net is routed above the pad row.
    let up = a[0].y_nm - 3_000_000;
    let corner = at(a[0].x_nm, up);
    let leg = route(&mut session, front, &[a[0], corner]);
    let stub = route(&mut session, front, &[corner, at(a[0].x_nm, up - 1_000_000)]);
    let (v1_at, v2_at) = (at(a[0].x_nm + 2_000_000, up), at(a[0].x_nm + 5_000_000, up));
    let (v1, v2) = (via(&mut session, v1_at), via(&mut session, v2_at));
    let to_v1 = route(&mut session, front, &[corner, v1_at]);
    let hop = route(&mut session, back, &[v1_at, v2_at]);
    let p = at(a[1].x_nm, up);
    let from_v2 = route(&mut session, front, &[v2_at, p, a[1]]);
    let q = at(a[1].x_nm + 1_500_000, up);
    let straight = route(&mut session, front, &[p, q]);
    let around = route(&mut session, front, &[p, at(p.x_nm, up - 2_000_000), at(q.x_nm, up - 2_000_000), q]);
    // A 30° bend: the last run falls 3 mm over 5.196152 mm into the third pad.
    let s = at(a[2].x_nm - 5_196_152, up);
    let last = route(&mut session, front, &[q, s, a[2]]);

    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let reply = session.execute(ROUTE_QUALITY, &json!({})).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "the report must not touch the document");
    assert_eq!(reply["revision"], revision);
    assert_eq!(session.execute(ROUTE_QUALITY, &json!({})).unwrap(), reply, "the report is deterministic");
    let quality = &reply["route_quality"];
    assert_eq!(quality["version"], 1);
    assert_eq!(quality["net_total"], 2);
    assert_eq!(quality["unassigned_objects"], 0);
    let kinds: Vec<&str> = quality["findings"].as_array().unwrap().iter().map(|finding| finding["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["loop", "detour", "via_pair", "off_angle_corner", "dangling_end"], "{:#}", quality["findings"]);
    assert_eq!(quality["counts"]["acute_corner"], 0);
    assert_eq!(quality["counts"]["single_layer_via"], 0);
    let findings = quality["findings"].as_array().unwrap();
    let problem_name = findings[0]["net"].clone();
    assert!(findings.iter().all(|finding| finding["net"] == problem_name));

    assert_eq!(items(&findings[0]), sorted(straight.iter().chain(&around).copied()));
    assert_eq!(findings[0]["detail"]["length_nm"], 1_500_000 + 2_000_000 + 1_500_000 + 2_000_000);

    let span = (a[1].x_nm - a[0].x_nm) + (a[2].x_nm - a[1].x_nm);
    let routed = 3_000_000
        + 1_000_000
        + 2_000_000
        + 3_000_000
        + (p.x_nm - v2_at.x_nm)
        + 3_000_000
        + 1_500_000
        + 5_500_000
        + (s.x_nm - q.x_nm)
        + (5_196_152_f64.hypot(3_000_000.)).round() as i64;
    let detour = &findings[1];
    assert_eq!(detour["detail"]["airwire_length_nm"], span);
    assert!((detour["detail"]["routed_length_nm"].as_i64().unwrap() - routed).abs() <= 1, "{detour}");
    assert!((detour["detail"]["ratio"].as_f64().unwrap() - routed as f64 / span as f64).abs() < 0.001, "{detour}");
    assert_eq!(detour["item_total"], 12);
    assert_eq!(detour["at"], json!(a[0]));

    let pair = &findings[2];
    assert_eq!(items(pair), sorted([v1, v2].into_iter().chain(hop.iter().copied())));
    assert_eq!(pair["at"], json!(v1_at));
    assert_eq!(pair["detail"]["hop_layer"], json!(back));
    assert_eq!(pair["detail"]["stay_layer"], json!(front));
    assert_eq!(pair["detail"]["hop_length_nm"], 3_000_000);

    let bend = &findings[3];
    assert_eq!(bend["at"], json!(s));
    assert_eq!(items(bend), sorted(last.iter().copied()));
    assert_eq!(bend["detail"]["bend_deg"], 30.0);
    assert_eq!(bend["detail"]["interior_deg"], 150.0);

    let end = &findings[4];
    assert_eq!(end["at"], json!(at(a[0].x_nm, up - 1_000_000)));
    assert_eq!(items(end), sorted(stub.iter().copied()));
    assert_eq!(end["detail"]["stub_length_nm"], 1_000_000);
    let _ = (leg, to_v1, from_v2);

    // The net rows: the clean net is complete with a ratio near one and no findings.
    let rows = quality["nets"].as_array().unwrap();
    let clean_row = rows.iter().find(|row| row["name"] != problem_name).unwrap();
    assert_eq!(clean_row["status"], "complete");
    assert_eq!(clean_row["findings"], 0);
    assert_eq!(clean_row["tracks"], 3);
    assert!(clean_row["detour_ratio"].as_f64().unwrap() < 1.2, "{clean_row}");
    let problem_row = rows.iter().find(|row| row["name"] == problem_name).unwrap();
    assert_eq!(problem_row["findings"], 5);
    assert_eq!(problem_row["vias"], 2);

    // The net filter reports only the clean net.
    let only_clean = report(&mut session, json!({"target":clean_target}));
    assert_eq!(only_clean["net_total"], 1);
    assert_eq!(only_clean["finding_total"], 0);
    assert_eq!(only_clean["nets"][0]["tracks"], json!(clean.len()));
    assert_eq!(report(&mut session, json!({"target":problem_target}))["finding_total"], 5);

    // The region keeps only the 30° corner; the limit keeps the first finding.
    let region =
        report(&mut session, json!({"region":{"min_x_nm":s.x_nm - 10,"min_y_nm":s.y_nm - 10,"max_x_nm":s.x_nm + 10,"max_y_nm":s.y_nm + 10}}));
    assert_eq!(region["finding_total"], 1);
    assert_eq!(region["findings"][0]["kind"], "off_angle_corner");
    let limited = report(&mut session, json!({"limit":1}));
    assert_eq!(
        (limited["findings"].as_array().unwrap().len(), limited["finding_total"].as_u64(), limited["findings_omitted"].as_u64()),
        (1, Some(5), Some(4))
    );
    assert_eq!(limited["nets"].as_array().unwrap().len(), 1);
    assert_eq!(limited["nets_omitted"], 1);
    assert!(session.execute(ROUTE_QUALITY, &json!({"limit":0})).is_err());
    assert!(session.execute(ROUTE_QUALITY, &json!({"limit":501})).is_err());
}

/// A via dropped onto the middle of a straight run splits it, and since both
/// sides stay on one layer the via is reported with the track it sits on.
#[test]
fn a_via_on_a_single_layer_run_is_reported() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let [_, (target, b)] = nets(&session);
    let tracks = route_clean(&mut session, front, &b);
    let middle = at((b[0].x_nm + b[1].x_nm) / 2, b[0].y_nm + 1_500_000);
    let stray = via(&mut session, middle);
    let quality = report(&mut session, json!({"target":target}));
    assert_eq!(quality["finding_total"], 1, "{:#}", quality["findings"]);
    let finding = &quality["findings"][0];
    assert_eq!(finding["kind"], "single_layer_via");
    assert_eq!(finding["at"], json!(middle));
    assert_eq!(items(finding), sorted([stray, tracks[1]]));
    assert_eq!(finding["detail"]["tracks"], 2);
}

/// A partly routed net has no detour ratio, and its dangling end is still found.
#[test]
fn an_incomplete_net_has_no_ratio() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let [_, (target, b)] = nets(&session);
    let tip = at(b[0].x_nm, b[0].y_nm + 2_000_000);
    let stub = route(&mut session, front, &[b[0], tip]);
    let quality = report(&mut session, json!({"target":target}));
    assert_eq!(quality["nets"][0]["status"], "incomplete");
    assert!(quality["nets"][0]["detour_ratio"].is_null());
    assert_eq!(quality["finding_total"], 1);
    assert_eq!(quality["findings"][0]["kind"], "dangling_end");
    assert_eq!(quality["findings"][0]["at"], json!(tip));
    assert_eq!(items(&quality["findings"][0]), sorted(stub));
}
