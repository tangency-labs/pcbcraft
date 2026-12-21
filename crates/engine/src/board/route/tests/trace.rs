//! Trace-mode fixtures: recorded pointer traces planned over command-built boards, committed
//! through `pcb.add_tracks` and checked against full DRC and the exhaustive clearance reference.
use super::*;
use crate::board::{
    route::trace::tests::{s_trace, separation},
    track::MAX_PATH_POINTS,
};

/// An empty two-layer board inside a 40 mm by 20 mm Board Outline, and its top copper layer.
fn open_board() -> (Session, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    add(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[p(0, 0),p(40_000_000, 0),p(40_000_000, 20_000_000),p(0, 20_000_000)]}),
    );
    let layer = copper_layers(&s)[0];
    (s, layer)
}

/// Add an unconnected 0.6 mm via and return its address.
fn via(s: &mut Session, at: Point) -> String {
    let before: BTreeSet<Uuid> = view(s).vias().iter().map(|v| v.id).collect();
    add(s, ADD_VIA, json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    view(s).vias().iter().find(|v| !before.contains(&v.id)).unwrap().id.to_string()
}

/// A trace request from the first sample to the last; the samples between are the trace.
fn traced(s: &Session, samples: &[Point]) -> (Request, Vec<Point>) {
    let request = request(s, samples[0], samples[samples.len() - 1]);
    (request, samples[1..samples.len() - 1].to_vec())
}

fn plan_trace(s: &Session, request: &Request, samples: &[Point]) -> Plan {
    s.plan_trace(&query(s), request, samples, DEFAULT_BUDGET, &|| false).unwrap()
}

/// Every corner of the plan turns by exactly 45°: mitred, never square or acute.
fn assert_mitred(plan: &Plan) {
    let heading = |a: Point, b: Point| ((b.x_nm - a.x_nm).signum(), (b.y_nm - a.y_nm).signum());
    for corner in plan.points.windows(3) {
        let (inward, outward) = (heading(corner[0], corner[1]), heading(corner[1], corner[2]));
        let dot = inward.0 * outward.0 + inward.1 * outward.1;
        let side = inward.0 * outward.1 - inward.1 * outward.0;
        assert!(dot > 0 && side != 0, "corner {:?} in {:?}", corner[1], plan.points);
    }
}

/// The copper of every track on the board, sorted, without identities (track IDs are random).
fn copper(s: &Session) -> Vec<(Uuid, i64, i64, i64, i64, i64)> {
    let mut copper: Vec<_> = view(s).tracks().iter().map(|t| (t.layer, t.width_nm, t.start.x_nm, t.start.y_nm, t.end.x_nm, t.end.y_nm)).collect();
    copper.sort_unstable();
    copper
}

/// The done test: a recorded S-shaped pointer trace gives a route of 45° legs with mitred
/// corners within one track width of the trace, clear of nearby vias at the clearance rule and
/// DRC clean when committed; a replay, a reopened copy and the command give identical copper.
#[test]
fn an_s_trace_routes_in_mitred_45_degree_legs_within_one_width_and_replays_identically() {
    let (mut s, layer) = open_board();
    let vias = [via(&mut s, p(10_000_000, 5_000_000)), via(&mut s, p(10_000_000, 10_000_000)), via(&mut s, p(18_000_000, 15_000_000))];
    let samples = s_trace(p(6_000_000, 10_000_000), 4_000_000, 40);
    let (request, trace) = traced(&s, &samples);
    let plan = plan_trace(&s, &request, &trace);
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert_eq!((plan.points.first(), plan.points.last()), (samples.first(), samples.last()));
    assert_posture(&plan, Posture::Diagonal);
    assert_mitred(&plan);
    let separation = separation(&samples, &plan.points);
    assert!(separation <= WIDTH as f64, "{separation} nm from the trace");
    assert_eq!(Some(plan.points.clone()), trace_guide(&samples, WIDTH), "free copper keeps the guide as traced");
    assert!(plan.probes <= DEFAULT_BUDGET);
    for id in &vias {
        assert!(gap_to(&s, &plan, id) >= 200_000., "{id}");
    }

    let q = query(&s);
    for _ in 0..3 {
        assert_eq!(s.plan_trace(&q, &request, &trace, DEFAULT_BUDGET, &|| false).unwrap(), plan);
    }
    let response = s.execute(PLAN_ROUTE, &json!({"from":request.head,"to":request.target,"layer":layer,"width_nm":WIDTH,"trace":trace})).unwrap();
    assert_eq!(response["route_plan"]["outcome"]["kind"], "reached");
    assert_eq!(response["route_plan"]["points"], json!(plan.points));

    let mut replay = Session::default();
    replay.open_snapshot(s.snapshot().unwrap());
    let replayed = plan_trace(&replay, &request, &trace);
    assert_eq!(replayed, plan);
    let revision = s.revision();
    commit_and_agree(&mut s, &plan, layer, WIDTH);
    assert_eq!(s.revision(), revision + 1, "one undo step");
    commit_and_agree(&mut replay, &replayed, layer, WIDTH);
    assert_eq!(copper(&s), copper(&replay));
}

/// Where the trace crosses other copper, the route walks round it at the clearance rule and
/// rejoins the trace, then follows the remaining trace exactly.
#[test]
fn a_trace_across_a_via_walks_round_it_and_rejoins_the_trace() {
    let (mut s, layer) = open_board();
    let blocker = via(&mut s, p(8_000_000, 10_000_000));
    let mut samples: Vec<Point> = (0..=16).map(|k| p(4_000_000 + k * 500_000, 10_000_000 + if k % 3 == 1 { 20_000 } else { 0 })).collect();
    samples.extend((1..=4).map(|k| p(12_000_000 + k * 500_000, 10_000_000 + k * 500_000)));
    samples.extend((1..=12).map(|k| p(14_000_000 + k * 500_000, 12_000_000)));
    let (request, trace) = traced(&s, &samples);
    let guide = trace_guide(&samples, WIDTH).unwrap();
    let plan = plan_trace(&s, &request, &trace);
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert_eq!((plan.points.first(), plan.points.last()), (samples.first(), samples.last()));
    assert_posture(&plan, Posture::Diagonal);
    let gap = gap_to(&s, &plan, &blocker);
    assert!(gap >= 200_000., "gap {gap}");
    assert!(plan.points.iter().any(|point| point.y_nm < 9_600_000 || point.y_nm > 10_400_000), "goes round the via: {plan:?}");
    let rejoined: Vec<_> = plan.points.iter().filter(|point| point.x_nm > 13_000_000).collect();
    assert!(rejoined.len() >= 2, "{plan:?}");
    assert!(rejoined.iter().all(|point| guide.contains(point)), "{plan:?} / {guide:?}");
    commit_and_agree(&mut s, &plan, layer, WIDTH);
}

/// A trace into a target enclosed by other copper is blocked at the last legal point, names
/// the enclosure and commits its legal prefix cleanly.
#[test]
fn a_trace_into_enclosed_copper_is_blocked_at_its_last_legal_point() {
    let (mut s, layer) = open_board();
    let ring = [p(20_000_000, 8_000_000), p(24_000_000, 8_000_000), p(24_000_000, 12_000_000), p(20_000_000, 12_000_000), p(20_000_000, 8_000_000)];
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":ring}));
    let samples: Vec<Point> = (0..=17).map(|k| p(5_000_000 + k * 1_000_000, 10_000_000)).collect();
    let (request, trace) = traced(&s, &samples);
    let plan = plan_trace(&s, &request, &trace);
    let Outcome::Blocked { last_legal } = plan.outcome else { panic!("{plan:?}") };
    assert_eq!(plan.points.last(), Some(&last_legal));
    assert!(plan.blocker.is_some(), "{plan:?}");
    let inside = (20_000_000..=24_000_000).contains(&last_legal.x_nm) && (8_000_000..=12_000_000).contains(&last_legal.y_nm);
    assert!(!inside, "{plan:?}");
    if plan.points.len() >= 2 {
        assert_eq!(plan.adjusted_target, Some(last_legal));
        commit_and_agree(&mut s, &plan, layer, WIDTH);
    }
}

/// A trace that loops back across its own earlier copper keeps its longest prefix that a track
/// path may carry, and is blocked there without naming other copper.
#[test]
fn a_self_crossing_trace_keeps_its_consistent_prefix() {
    let (mut s, layer) = open_board();
    let samples = [p(4_000_000, 4_000_000), p(14_000_000, 4_000_000), p(14_000_000, 8_000_000), p(9_000_000, 8_000_000), p(9_000_000, 2_000_000)];
    let (request, trace) = traced(&s, &samples);
    let plan = plan_trace(&s, &request, &trace);
    let Outcome::Blocked { last_legal } = plan.outcome else { panic!("{plan:?}") };
    assert_eq!(plan.points.last(), Some(&last_legal));
    assert_eq!(plan.blocker, None);
    assert!(plan.points.len() >= 4, "{plan:?}");
    assert!(last_legal.y_nm > 4_000_000, "stops before reaching its own first leg: {plan:?}");
    assert_posture(&plan, Posture::Diagonal);
    commit_and_agree(&mut s, &plan, layer, WIDTH);
}

/// Trace mode refuses other modes, the 90° posture, a previous route and malformed samples,
/// from the planner and the command alike, without editing the project.
#[test]
fn trace_requests_are_validated_before_planning() {
    let (mut s, layer) = open_board();
    let samples = s_trace(p(6_000_000, 10_000_000), 4_000_000, 20);
    let (request, trace) = traced(&s, &samples);
    let q = query(&s);
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let refused = |request: &Request, trace: &[Point]| {
        matches!(s.plan_trace(&q, request, trace, DEFAULT_BUDGET, &|| false), Err(CommandError::InvalidParams(_)))
    };
    assert!(refused(&Request { mode: Mode::Shove, ..request.clone() }, &trace));
    assert!(refused(&Request { mode: Mode::Highlight, ..request.clone() }, &trace));
    assert!(refused(&Request { posture: Posture::Orthogonal, ..request.clone() }, &trace));
    assert!(refused(&Request { previous: vec![request.head, request.target], ..request.clone() }, &trace));
    assert!(refused(&request, &[p(1_000_000, 1_000_000); MAX_PATH_POINTS + 1]));
    assert!(refused(&request, &[p(i64::MAX, 0)]));
    assert!(refused(&Request { width_nm: 1, ..request.clone() }, &trace));
    assert!(s.plan_trace(&q, &request, &trace, 0, &|| false).is_err());
    // Invalid copper layers must be rejected even with empty `fixed` and an unbuildable guide.
    let direct_refused = |request: &Request, samples: &[Point]| {
        matches!(crate::board::route::trace(&q, request, samples, DEFAULT_BUDGET, &|| false), Err(CommandError::InvalidParams(_)))
    };
    let foreign = Uuid::from_u128(0xdead_beef);
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let reversal = super::request(&s, p(0, 0), p(1_000_000, 0));
    let reversal_samples = [p(10_000_000, 0)];
    for invalid_layer in [foreign, outline] {
        let bad = Request { layer: invalid_layer, ..reversal.clone() };
        assert!(refused(&bad, &reversal_samples));
        assert!(direct_refused(&bad, &reversal_samples));
        let bad_origin = Request { origin: Some((reversal.head, invalid_layer)), ..reversal.clone() };
        assert!(refused(&bad_origin, &reversal_samples));
        assert!(direct_refused(&bad_origin, &reversal_samples));
    }
    let unbuildable = s.plan_trace(&q, &reversal, &reversal_samples, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!((unbuildable.outcome, unbuildable.probes, unbuildable.points), (Outcome::Incomplete, 0, vec![reversal.head]));
    let too_long = vec![request.head; MAX_PATH_POINTS + 1];
    let mut command = |extra: Value| {
        let mut params = json!({"from":request.head,"to":request.target,"layer":layer,"trace":trace});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        s.execute(PLAN_ROUTE, &params)
    };
    assert!(command(json!({})).is_ok());
    assert!(command(json!({"mode":"shove"})).is_err());
    assert!(command(json!({"posture":"orthogonal"})).is_err());
    assert!(command(json!({"previous":[request.head]})).is_err());
    assert!(command(json!({"trace":too_long})).is_err());
    assert!(command(json!({"trace":[{"x_nm":0}]})).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Cancellation, a stale query and an old revision plan nothing; the probe budget is never
/// exceeded; and a trace needing more than 256 vertices is incomplete without probing.
#[test]
fn trace_plans_honour_cancellation_staleness_budgets_and_vertex_limits() {
    let (mut s, layer) = open_board();
    let samples = s_trace(p(6_000_000, 10_000_000), 4_000_000, 40);
    let (request, trace) = traced(&s, &samples);
    let q = query(&s);
    let canceled = s.plan_trace(&q, &request, &trace, DEFAULT_BUDGET, &|| true).unwrap();
    assert_eq!((canceled.outcome, canceled.probes, canceled.points), (Outcome::Canceled, 0, vec![request.head]));
    let mut incomplete = 0;
    for budget in [1, 2, 3, 5, 8, 13, 21, 34] {
        let plan = s.plan_trace(&q, &request, &trace, budget, &|| false).unwrap();
        assert!(plan.probes <= budget, "{budget}: {plan:?}");
        if plan.outcome == Outcome::Incomplete {
            incomplete += 1;
            assert_eq!(plan.points, vec![request.head]);
        }
    }
    assert!(incomplete > 0);
    let zigzag: Vec<Point> = (0..=200).map(|k| p(5_000_000 + k * 100_000, if k % 2 == 0 { 9_500_000 } else { 10_500_000 })).collect();
    let (wild, wild_trace) = traced(&s, &zigzag);
    let refused = s.plan_trace(&q, &wild, &wild_trace, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!((refused.outcome, refused.probes, refused.points), (Outcome::Incomplete, 0, vec![wild.head]));
    let revision = s.revision();
    let stale = json!({"from":request.head,"to":request.target,"layer":layer,"trace":trace,"expected_revision":revision + 1});
    assert_eq!(s.execute(PLAN_ROUTE, &stale).unwrap()["route_plan"]["outcome"]["kind"], "stale");
    via(&mut s, p(30_000_000, 10_000_000));
    let old = s.plan_trace(&q, &request, &trace, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!((old.outcome, old.probes, old.points.len()), (Outcome::Stale, 0, 0));
}

/// A trace that only returns to its head plans a one-point reached route with nothing to add;
/// a head inside other copper is blocked where it starts.
#[test]
fn degenerate_and_illegal_starts_follow_the_walkaround_contract() {
    let (mut s, _) = open_board();
    let home = p(6_000_000, 6_000_000);
    let request = request(&s, home, home);
    let stay = plan_trace(&s, &request, &[home, home]);
    assert_eq!((stay.outcome, stay.points), (Outcome::Reached, vec![home]));
    // The head's copper would lie 75 µm from the via without touching it: inside its clearance.
    let centre = p(30_000_000, 10_000_000);
    via(&mut s, p(30_000_000, 10_500_000));
    let (inside, trace) = traced(&s, &[centre, p(32_000_000, 10_000_000), p(34_000_000, 10_000_000)]);
    let blocked = plan_trace(&s, &inside, &trace);
    assert!(blocked.start_blocked, "{blocked:?}");
    assert_eq!((blocked.outcome, blocked.points), (Outcome::Blocked { last_legal: centre }, vec![centre]));
}

/// Trace mode explicitly refuses non-empty prior track replacements and via moves rather than
/// silently ignoring displaced copper.
#[test]
fn trace_rejects_prior_displacements() {
    let (mut s, layer) = open_board();
    let rev = s.revision();
    let track_pts = [p(20_000_000, 10_000_000), p(25_000_000, 10_000_000)];
    s.execute(crate::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": track_pts, "expected_revision": rev})).unwrap();
    let track_id = view(&s).tracks().iter().find(|t| t.start == track_pts[0] && t.end == track_pts[1]).unwrap().id;
    let via_at = p(30_000_000, 12_000_000);
    via(&mut s, via_at);
    let via_id = view(&s).vias().iter().find(|v| v.at == via_at).unwrap().id;
    let samples = s_trace(p(6_000_000, 10_000_000), 4_000_000, 20);
    let (request, trace) = traced(&s, &samples);
    let q = query(&s);
    let moved_track = crate::board::track::replacements::Replacement {
        track: track_id,
        points: vec![p(20_000_000, 11_000_000), p(25_000_000, 11_000_000)],
    };
    let moved_via = crate::board::route::ViaMove { via: via_id, at: p(30_000_000, 13_000_000) };
    let with_track = Request { replacements: vec![moved_track.clone()], ..request.clone() };
    let with_via = Request { via_moves: vec![moved_via], ..request.clone() };
    for bad in [&with_track, &with_via] {
        match s.plan_trace(&q, bad, &trace, DEFAULT_BUDGET, &|| false) {
            Err(CommandError::InvalidParams(msg)) => assert!(msg.contains("prior displacements"), "{msg}"),
            other => panic!("expected InvalidParams for trace with prior displacements, got {other:?}"),
        }
    }
    let err = s
        .execute(
            PLAN_ROUTE,
            &json!({
                "from": request.head,
                "to": request.target,
                "layer": layer,
                "trace": trace,
                "replacements": [{"track": track_id, "points": moved_track.points}],
            }),
        )
        .unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("prior displacements")), "{err:?}");
    let err = s
        .execute(
            PLAN_ROUTE,
            &json!({
                "from": request.head,
                "to": request.target,
                "layer": layer,
                "trace": trace,
                "via_moves": [{"via": via_id, "at": moved_via.at}],
            }),
        )
        .unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("prior displacements")), "{err:?}");
}
