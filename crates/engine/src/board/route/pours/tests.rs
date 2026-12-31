//! Routing on filled boards: plane contacts from the shared fill, MCP planning and placement,
//! post-commit design-check agreement and refusal of superseded prepared edits.
use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, REFILL_ZONES, SET_RULES, Session,
    board::{
        clearance::{ClearanceQuery, ObjectKind},
        drc::{Kind, Report},
        route::{MAX_BUDGET, Mode, Outcome, PLAN_ROUTE, Posture, Request},
        track::tests::{copper_layers, routed_fixture, view},
        zones::{ADD_ZONE, Options, SET_ZONE},
    },
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};

/// Board coordinates in tenths of a millimetre.
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * 100_000, y_nm: y * 100_000 }
}

const WIDTH: i64 = 250_000;

/// The routed fixture inside a closed Board Outline, so its pours can be calculated.
fn board() -> Session {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline(&mut s);
    s
}

/// The first registered net, as an authoring target for zones and vias.
fn first_net(s: &Session) -> Value {
    let anchor = s.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    json!({"kind":"derived","anchor":anchor})
}

/// Author one zone of the first net on the front copper layer and return its ID.
fn add_zone(s: &mut Session, points: [Point; 4], options: Options) -> Uuid {
    let layer = copper_layers(s)[0];
    s.apply(ADD_ZONE, &json!({"layer":layer,"target":first_net(s),"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
    view(s).zones()[0].id
}

/// Pour copper through the shared command; it changes neither revision nor history.
fn refill(s: &mut Session) {
    let revision = s.revision();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(s.revision(), revision);
}

/// Add a through via, optionally on a net, with a track ending on it on each copper layer.
fn add_via(s: &mut Session, at: Point, net: Option<Value>, followers: bool) -> Uuid {
    let mut params = json!({"at":at,"expected_revision":s.revision()});
    if let Some(net) = net {
        params["target"] = net;
    }
    s.apply(ADD_VIA, &params).unwrap();
    let via = view(s).vias().iter().find(|v| v.at == at).unwrap().id;
    if followers {
        for layer in copper_layers(s) {
            let from = Point { y_nm: at.y_nm - 3_000_000, ..at };
            s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":WIDTH,"points":[from,at],"expected_revision":s.revision()})).unwrap();
        }
    }
    via
}

fn query(s: &Session) -> ClearanceQuery {
    s.clearance_query_with_rules(view(s).target, &json!({})).unwrap()
}

fn check(s: &Session) -> Report {
    let board = view(s);
    board.check_design(board.effective_rules().values)
}

fn count(report: &Report, kind: Kind) -> usize {
    report.counts.get(&kind).copied().unwrap_or(0)
}

/// A via without a net sits in a pour of the first net; the incoming route passes 0.3 mm from it.
const VIA: (i64, i64) = (50, 160);

/// The via and its followers are placed before the zone: `pcb.add_via` gives a via placed
/// inside a zone that zone's net, which would make the pour its own plane and pin it.
fn foreign_pour_board() -> (Session, Uuid) {
    let mut s = board();
    let via = add_via(&mut s, p(VIA.0, VIA.1), None, true);
    add_zone(&mut s, [p(0, 110), p(200, 110), p(200, 220), p(0, 220)], Options::default());
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().net_assignment, None, "the via stays foreign to the pour");
    refill(&mut s);
    (s, via)
}

fn shove_request(s: &Session) -> Request {
    Request {
        mode: Mode::ShoveVias,
        merge_same_net: false,
        fixed: Vec::new(),
        replacements: Vec::new(),
        via_moves: Vec::new(),
        head: p(20, VIA.1 + 3),
        target: p(80, VIA.1 + 3),
        layer: copper_layers(s)[0],
        origin: None,
        width_nm: WIDTH,
        posture: Posture::Diagonal,
        flipped: false,
        previous: Vec::new(),
    }
}

/// With pours enabled and filled, `pcb.plan_route` moves a via through a pour of another net,
/// and `pcb.add_tracks` places the route and the move in one step. The design check then
/// refills around the moved copper and finds nothing new.
#[test]
fn mcp_route_moves_a_via_through_a_foreign_pour_and_the_design_check_agrees() {
    let (mut s, via) = foreign_pour_board();
    let zones = view(&s).zones().to_vec();
    let before = check(&s);
    let layer = copper_layers(&s)[0];
    let revision = s.revision();
    let response = s
        .execute(
            PLAN_ROUTE,
            &json!({"from":p(20,VIA.1+3),"to":p(80,VIA.1+3),"layer":layer,"width_nm":WIDTH,"mode":"shove_vias","expected_revision":revision}),
        )
        .unwrap();
    let plan = &response["route_plan"];
    assert_eq!(plan["outcome"]["kind"], "reached", "{plan}");
    assert_eq!(plan["via_moves"].as_array().map(Vec::len), Some(1), "{plan}");
    assert_eq!(plan["via_moves"][0]["via"], json!(via));
    let moved: Point = serde_json::from_value(plan["via_moves"][0]["at"].clone()).unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({"layer":layer,"width_nm":WIDTH,"points":plan["points"],"via_moves":plan["via_moves"],
        "replacements":plan["replacements"],"expected_revision":revision}),
    )
    .unwrap();
    assert_eq!(s.revision(), revision + 1, "one undo step");
    let board = view(&s);
    assert_eq!(board.vias().iter().find(|v| v.id == via).unwrap().at, moved);
    assert_eq!(board.zones(), zones);
    assert!(board.zone_fill_enabled());

    let after = check(&s);
    for kind in [Kind::Clearance, Kind::Short, Kind::ZoneDisconnected, Kind::ZoneFillUnavailable] {
        assert!(count(&after, kind) <= count(&before, kind), "{kind:?}: {:?}", after.violations);
    }
    assert_eq!(count(&after, Kind::ZoneFillUnavailable), 0, "{:?}", after.violations);
    assert!(after.violations.iter().all(|v| !v.items.contains(&via.to_string()) || !matches!(v.kind, Kind::Clearance | Kind::Short)));
    // The check poured the new revision; that fill keeps its clearance from the moved via.
    let (_, fill) = view(&s).completed_zone_fill().expect("the design check pours the current revision");
    let query = query(&s);
    let moved = query.objects().iter().find(|o| o.kind == ObjectKind::Via && o.name == via.to_string()).unwrap();
    let clearance = view(&s).effective_rules().values.clearance_nm;
    for island in fill.zones.iter().flat_map(|zone| &zone.islands) {
        assert!(!crate::board::fill::intersects_copper(&island.region, &moved.contour, clearance).unwrap());
    }
}

/// A via touching filled copper of its own net keeps that plane connection: the planner leaves
/// it in place and `pcb.add_tracks` refuses a submitted move without editing the board.
#[test]
fn a_via_on_its_own_filled_plane_stays_fixed_and_a_submitted_move_is_refused() {
    let mut s = board();
    add_zone(&mut s, [p(0, 110), p(200, 110), p(200, 220), p(0, 220)], Options::default());
    let net = first_net(&s);
    let via = add_via(&mut s, p(VIA.0, VIA.1), Some(net), false);
    refill(&mut s);
    let query = query(&s);
    let object = query.objects().iter().find(|o| o.kind == ObjectKind::Via && o.name == via.to_string()).unwrap();
    let mut planes = PlaneContacts::default();
    assert!(planes.pins(query.authority(), object).unwrap());
    assert_eq!(planes.basis(query.authority()), Basis::Filled);

    let plan = s.plan_route(&query, &shove_request(&s), MAX_BUDGET, &|| false).unwrap();
    assert!(plan.via_moves.iter().all(|m| m.via != via), "{plan:?}");

    let (bytes, revision) = (encode_documents(s.snapshot().unwrap()).unwrap(), s.revision());
    let layer = copper_layers(&s)[0];
    let error = s
        .apply(
            ADD_TRACKS,
            &json!({"layer":layer,"width_nm":WIDTH,"points":[p(20,200),p(80,200)],
            "via_moves":[{"via":via,"at":p(VIA.0,VIA.1-20)}],"expected_revision":revision}),
        )
        .unwrap_err();
    assert!(error.to_string().contains("copper pour of its own net"), "{error}");
    assert_eq!((encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (bytes, revision));
}

/// While fill is pending the authored outline stands in for it. Once poured, only retained
/// copper counts: an island removed for its area no longer holds the via in place.
#[test]
fn plane_contacts_use_the_current_fill_and_fall_back_to_outlines() {
    let mut s = board();
    let options = Options { min_island_area_nm2: 10_000_000_000_000, ..Options::default() };
    let zone = add_zone(&mut s, [p(40, 150), p(60, 150), p(60, 170), p(40, 170)], options);
    let net = first_net(&s);
    let via = add_via(&mut s, p(VIA.0, VIA.1), Some(net), false);
    let pins = |s: &Session| {
        let query = query(s);
        let object = query.objects().iter().find(|o| o.kind == ObjectKind::Via && o.name == via.to_string()).unwrap();
        let mut planes = PlaneContacts::default();
        let pinned = planes.pins(query.authority(), object).unwrap();
        (planes.basis(query.authority()), pinned)
    };
    assert_eq!(pins(&s), (Basis::Outlines, true), "pending fill");
    let pending = query(&s);
    refill(&mut s);
    assert!(!pending.authority().is_current(&s), "a repour supersedes the capture");
    let (_, fill) = view(&s).completed_zone_fill().unwrap();
    assert!(fill.zones.iter().all(|z| z.islands.is_empty()), "the 4 mm² island is below the minimum area");
    assert_eq!(pins(&s), (Basis::Filled, false));

    s.apply(SET_ZONE, &json!({"zone":zone,"options":Options::default(),"expected_revision":s.revision()})).unwrap();
    assert_eq!(pins(&s), (Basis::Outlines, true), "an authored zone edit leaves the new fill pending");
    refill(&mut s);
    assert_eq!(pins(&s), (Basis::Filled, true));
    s.execute(crate::UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(pins(&s), (Basis::Removed, false));
}

/// A prepared route-and-via edit captured on one pour is refused after a refill, a zone edit or
/// an effective-rule change, leaving copper, revision and history as those changes left them.
#[test]
fn superseded_route_previews_are_refused_without_editing() {
    let (mut s, via) = foreign_pour_board();
    let zone = view(&s).zones()[0].id;
    let request = shove_request(&s);
    let captured = query(&s);
    let plan = s.plan_route(&captured, &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.via_moves.iter().any(|m| m.via == via), "{plan:?}");
    let prepare = |s: &Session| {
        let params = json!({"layer":request.layer,"width_nm":WIDTH,"points":plan.points,"via_moves":plan.via_moves,
            "replacements":plan.replacements,"expected_revision":s.revision()});
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
        while !job.step(256) {}
        job.take_result().unwrap().unwrap()
    };
    let refused = |s: &mut Session, prepared: crate::board::track::preparation::PreparedCopperEdit| {
        let (bytes, revision) = (encode_documents(s.snapshot().unwrap()).unwrap(), s.revision());
        let error = s.commit_copper_edit(prepared).unwrap_err();
        assert!(error.to_string().contains("stale"), "{error}");
        assert_eq!((encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (bytes, revision));
    };

    let prepared = prepare(&s);
    refill(&mut s);
    assert_eq!(s.plan_route(&captured, &request, MAX_BUDGET, &|| false).unwrap().outcome, Outcome::Stale);
    refused(&mut s, prepared);

    let prepared = prepare(&s);
    s.apply(SET_ZONE, &json!({"zone":zone,"points":[p(0,110),p(210,110),p(210,220),p(0,220)],"expected_revision":s.revision()})).unwrap();
    refused(&mut s, prepared);

    let prepared = prepare(&s);
    let mut rules = view(&s).effective_rules().values;
    rules.clearance_nm += 50_000;
    s.apply(SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    refused(&mut s, prepared);
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, p(VIA.0, VIA.1));
}
