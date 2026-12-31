//! Original command-built fixtures: every plan is committed through `pcb.add_tracks` and must
//! agree with full DRC and the exhaustive clearance reference about the new copper.
use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP,
    board::{
        clearance::Results,
        drc::{
            Kind,
            tests::{outline, outline_square},
        },
        geometry::Contour,
        track::{SET_COPPER_LOCKED, tests::copper_layers, tests::routed_fixture, tests::view},
    },
    persistence::{decode_documents, encode_documents},
};
use std::collections::BTreeSet;

mod arcs;
mod folds;
mod trace;

const WIDTH: i64 = 250_000;

/// Suspension preserves the exact synchronous plan, with bounded probe progress and no edits.
#[test]
fn captured_planning_yields_and_matches_the_shared_solver() {
    let mut s = board();
    add(&mut s, ADD_VIA, json!({"at":p(4_000_000,10_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let request = request(&s, p(1_000_000, 10_000_000), p(7_000_000, 11_000_000));
    let expected = plan(&s, &request);
    for batch in [1, 7, 256] {
        let context = s.route_planning(view(&s).target).unwrap();
        let mut job = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
        assert!(!job.step(0));
        assert!(job.take_result().unwrap().is_none());
        let mut completed = false;
        for _ in 0..100_000 {
            let before = job.progress().completed;
            completed = job.step(batch);
            assert!(job.progress().completed <= before + batch);
            if completed {
                break;
            }
        }
        assert!(completed);
        assert_eq!(job.take_result().unwrap().unwrap(), expected);
        assert!(job.take_result().unwrap().is_none());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    let context = s.route_planning(view(&s).target).unwrap();
    let mut abandoned = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
    assert!(!abandoned.step(1));
    drop(abandoned);
    let mut next = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
    while !next.step(256) {}
    assert_eq!(next.take_result().unwrap().unwrap(), expected);
    s.apply("project.rename", &json!({"name":"Changed while planning"})).unwrap();
    assert!(!next.source().is_current(&s));
    assert!(s.prepare_route_plan(&context, request, DEFAULT_BUDGET).is_err());
}

/// Warm capture does not start cold projection; its continuation
/// retains exact search progress and still carries revocable source authority.
#[test]
fn cached_planning_skips_cold_queries_and_resumes_exactly() {
    let mut s = board();
    add(&mut s, ADD_VIA, json!({"at":p(4_000_000,10_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let request = request(&s, p(1_000_000, 10_000_000), p(7_000_000, 11_000_000));
    let context = s.route_planning(view(&s).target).unwrap();
    assert!(context.try_prepare_cached(request.clone(), DEFAULT_BUDGET).unwrap().is_none());
    let mut cold = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
    while !cold.step(8) {}
    let expected = cold.take_result().unwrap().unwrap();
    let mut warm = context.try_prepare_cached(request.clone(), DEFAULT_BUDGET).unwrap().unwrap();
    assert!(!warm.step(1), "the detour must yield before finishing");
    let progress = warm.progress().completed;
    while !warm.step(8) {}
    assert!(warm.progress().completed >= progress);
    assert_eq!(warm.take_result().unwrap().unwrap(), expected);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("project.rename", &json!({"name":"Changed while planning"})).unwrap();
    assert!(!warm.source().is_current(&s));
    assert!(s.prepare_route_plan(&context, request, DEFAULT_BUDGET).is_err());
}

/// A diagonal encloses all same-layer tracks in its XY bounds without passing near
/// their copper. Count the warm job's work rather than imposing a wall-clock CI limit.
#[test]
fn dense_warm_neck_down_probe_yields_and_can_be_superseded() {
    use crate::board::{clearance::ROUTE_VISITS, track::Track};
    use std::{sync::Arc, time::Instant};

    for count in [10_000, 65_536] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        let layer = copper_layers(&s)[0];
        let mut project = s.project().unwrap().clone();
        Arc::make_mut(&mut project.board).tracks = (0..count)
            .map(|i| {
                let x = 35_000_000 + i64::from(i % 256) * 100_000;
                let y = 5_000_000 + i64::from(i / 256) * 100_000;
                Track { id: Uuid::from_u128(1 + u128::from(i as u32)), locked: false, layer, width_nm: 10_000, start: p(x, y), end: p(x + 25_000, y) }
            })
            .collect();
        s.open_snapshot(Arc::new(project));
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let mut diagonal = request(&s, p(0, 0), p(70_000_000, 70_000_000));
        diagonal.width_nm = 300_000;
        let short = request(&s, p(0, 0), p(3_000_000, 0));
        let contour = Contour::capsule(diagonal.head, diagonal.target, 150_000.);
        assert_eq!(query(&s).candidates(&contour, &[layer]).unwrap().len(), count as usize);

        let context = s.route_planning(view(&s).target).unwrap();
        let mut prepare = s.prepare_route_plan(&context, short.clone(), DEFAULT_BUDGET).unwrap();
        for _ in 0..100_000 {
            if prepare.step(256) {
                break;
            }
        }
        let expected = prepare.take_result().unwrap().unwrap();
        assert_eq!(expected.outcome, Outcome::Reached);
        let mut warm = context.try_prepare_cached(diagonal, DEFAULT_BUDGET).unwrap().unwrap();
        ROUTE_VISITS.set(0);
        let started = Instant::now();
        assert!(!warm.step(8), "dense warm lookup must stay resumable on the inline path");
        let elapsed = started.elapsed();
        let first_visits = ROUTE_VISITS.get();
        assert!((1..=8 * 32).contains(&first_visits));
        assert_eq!(warm.progress().completed, 2, "the head probe finished and the straight speculative query is still in flight");
        assert!(warm.take_result().unwrap().is_none());
        for _ in 0..8 {
            let before_slice = ROUTE_VISITS.get();
            assert!(!warm.step(8), "browser/native job slices must also suspend");
            assert!((1..=8 * 32).contains(&(ROUTE_VISITS.get() - before_slice)));
        }
        let canceled_at = ROUTE_VISITS.get();
        assert!(canceled_at < count as usize);
        drop(warm);
        assert_eq!(ROUTE_VISITS.get(), canceled_at, "cancellation cannot drain the remaining traversal");
        let mut replacement = context.try_prepare_cached(short, DEFAULT_BUDGET).unwrap().unwrap();
        for _ in 0..100 {
            if replacement.step(8) {
                break;
            }
        }
        assert_eq!(replacement.take_result().unwrap().unwrap(), expected);
        assert!(ROUTE_VISITS.get() - canceled_at < 256, "the replacement must not replay the canceled search");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(revision, s.revision());
        assert!(s.apply("edit.undo", &Value::Null).is_err());
        eprintln!(
            "tracks={count} operation=warm_step_8 first_visits={first_visits} canceled_at={canceled_at} elapsed_us={:.3}",
            elapsed.as_secs_f64() * 1e6
        );
    }
}

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn query(s: &Session) -> ClearanceQuery {
    s.clearance_query_with_rules(view(s).target, &json!({})).unwrap()
}

fn request(s: &Session, head: Point, target: Point) -> Request {
    Request {
        mode: Default::default(),
        merge_same_net: false,
        fixed: Vec::new(),
        replacements: Vec::new(),
        via_moves: Vec::new(),
        head,
        target,
        layer: copper_layers(s)[0],
        origin: None,
        width_nm: WIDTH,
        posture: Posture::Diagonal,
        flipped: false,
        previous: Vec::new(),
    }
}

fn plan(s: &Session, request: &Request) -> Plan {
    s.plan_route(&query(s), request, DEFAULT_BUDGET, &|| false).unwrap()
}

/// The routed fixture inside a closed Board Outline from (-5, -5) mm to (25, 35) mm.
fn board() -> Session {
    let mut s = routed_fixture();
    outline(&mut s);
    s
}

fn pad(s: &Session, footprint: &str, number: &str) -> Point {
    view(s).footprints().find(|f| f.id == footprint).unwrap().pads.into_iter().find(|p| p.number == number).unwrap().center
}

fn add(s: &mut Session, command: &str, params: Value) {
    let mut params = params;
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Every leg follows the requested posture.
fn assert_posture(plan: &Plan, posture: Posture) {
    assert!(plan.points.windows(2).all(|leg| posture.allows(leg[0], leg[1])), "{:?}", plan.points);
}

/// Commit the plan's points with the shared command, then require full DRC and the exhaustive
/// pair reference to report no clearance, short, edge or width finding about the new copper.
/// Returns the new tracks' addresses.
fn commit_and_agree(s: &mut Session, plan: &Plan, layer: Uuid, width_nm: i64) -> BTreeSet<String> {
    let before: BTreeSet<_> = view(s).tracks().iter().map(|t| t.id).collect();
    let mut params = json!({"layer":layer,"width_nm":width_nm,"points":plan.points});
    if let Some(leg) = plan.narrowed {
        let mut widths = vec![width_nm; plan.points.len() - 1];
        widths[leg.index] = leg.width_nm;
        params["segment_widths_nm"] = json!(widths);
    }
    add(s, ADD_TRACKS, params);
    let added: BTreeSet<String> = view(s).tracks().iter().filter(|t| !before.contains(&t.id)).map(|t| t.id.to_string()).collect();
    assert_eq!(added.len(), plan.points.len() - 1);
    let report = view(s).check_design(view(s).effective_rules().values);
    for violation in &report.violations {
        if matches!(violation.kind, Kind::Clearance | Kind::Short | Kind::EdgeClearance | Kind::OutsideBoard | Kind::TrackWidth) {
            assert!(!violation.items.iter().any(|item| added.contains(item)), "{violation:?}");
        }
    }
    let q = query(s);
    let names = |r: &Results| -> Vec<(String, String)> {
        let objects = q.objects();
        r.decisions
            .iter()
            .filter(|d| d.clearance_violation || d.conflicting_nets)
            .map(|d| (d.first.map(|i| objects[i].name.clone()).unwrap_or_default(), objects[d.second].name.clone()))
            .collect()
    };
    for (a, b) in names(&q.exhaustive_pairs()) {
        assert!(!added.contains(&a) && !added.contains(&b), "{a} / {b}");
    }
    added
}

/// The smallest copper gap between the plan's track and one source object.
fn gap_to(s: &Session, plan: &Plan, object: &str) -> f64 {
    let q = query(s);
    let obstacle = q.objects().iter().find(|o| o.name == object).unwrap().contour.clone();
    plan.points.windows(2).map(|leg| Contour::segment(leg[0], leg[1], WIDTH).unwrap().gap(&obstacle)).fold(f64::INFINITY, f64::min)
}

/// A route between two ACCEPTED pads goes round the unconnected pad between them, hugging it
/// at exactly the clearance rule plus at most a few nanometres of rounding, in 45° legs.
#[test]
fn a_route_hugs_a_pad_at_the_clearance_rule_and_agrees_with_drc() {
    let mut s = board();
    let (head, target) = (pad(&s, "footprint-6", "2"), pad(&s, "footprint-8", "2"));
    let plan = plan(&s, &request(&s, head, target));
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert_eq!((plan.points.first(), plan.points.last()), (Some(&head), Some(&target)));
    assert!(plan.probes <= DEFAULT_BUDGET);
    assert_posture(&plan, Posture::Diagonal);
    let gap = gap_to(&s, &plan, "footprint-6:1");
    assert!((200_000. ..200_010.).contains(&gap), "gap {gap}");
    let ratsnest = view(&s).ratsnest().unwrap().lines.len();
    let layer = copper_layers(&s)[0];
    commit_and_agree(&mut s, &plan, layer, WIDTH);
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), ratsnest - 1, "the route makes its connection");
}

/// An unconnected physical terminal must not acquire another pad's net just because
/// a speculative route overlaps it. The same obstacle rule applies in either direction.
#[test]
fn an_unconnected_pad_cannot_route_into_a_named_pad() {
    let mut s = board();
    let footprint = view(&s).footprints().find(|f| f.pads.iter().any(|p| p.net.is_some()) && f.pads.iter().any(|p| p.net.is_none())).unwrap();
    let named = footprint.pads.iter().find(|p| p.net.is_some()).unwrap().center;
    let unconnected = footprint.pads.iter().find(|p| p.net.is_none()).unwrap().center;
    for (head, target) in [(unconnected, named), (named, unconnected)] {
        let request = request(&s, head, target);
        let result = plan(&s, &request);
        assert_ne!(result.outcome, Outcome::Reached, "a route must not silently assign the other terminal: {result:?}");
        // Even a caller-supplied previous crossing cannot grant that exemption in confirmation.
        let reused = plan(&s, &Request { previous: vec![head, target], ..request });
        assert_ne!(reused.outcome, Outcome::Reached);
    }
    let layer = copper_layers(&s)[0];
    let end = p(named.x_nm, named.y_nm + 5_000_000);
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":[named,end]}));
    let obstacle = view(&s).tracks().last().unwrap().id.to_string();
    let result = plan(&s, &request(&s, unconnected, p(named.x_nm + 2_000_000, named.y_nm + 4_000_000)));
    assert_eq!(result.outcome, Outcome::Reached, "{result:?}");
    assert!(gap_to(&s, &result, &obstacle) >= 200_000., "the unnamed route must go around the named track");
}

/// A free-space route goes round a standalone via in either posture and agrees with DRC.
#[test]
fn a_route_walks_around_a_via_in_both_postures() {
    for posture in [Posture::Diagonal, Posture::Orthogonal] {
        let mut s = board();
        add(&mut s, ADD_VIA, json!({"at":p(4_000_000, 10_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
        let mut request = request(&s, p(1_000_000, 10_000_000), p(7_000_000, 11_000_000));
        request.posture = posture;
        let plan = plan(&s, &request);
        assert_eq!(plan.outcome, Outcome::Reached, "{posture:?} {plan:?}");
        assert_posture(&plan, posture);
        let via = view(&s).vias()[0].id.to_string();
        assert!(gap_to(&s, &plan, &via) >= 200_000.);
        commit_and_agree(&mut s, &plan, request.layer, WIDTH);
    }
}

/// A wall with a narrow gap admits a route that fits it and blocks a wider one, which stops at
/// its last legal point and names the wall.
#[test]
fn a_narrow_channel_admits_a_fitting_route_and_blocks_a_wider_one() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    add(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[p(0, 0),p(20_000_000, 0),p(20_000_000, 10_000_000),p(0, 10_000_000)]}),
    );
    let layer = copper_layers(&s)[0];
    // Two walls from the board edges leave 0.62 mm of free copper gap at x = 10 mm.
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":[p(10_000_000, 0),p(10_000_000, 4_600_000)]}));
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":[p(10_000_000, 5_420_000),p(10_000_000, 10_000_000)]}));
    let mut fits = request(&s, p(2_000_000, 2_000_000), p(18_000_000, 8_000_000));
    fits.width_nm = 200_000;
    let through = s.plan_route(&query(&s), &fits, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(through.outcome, Outcome::Reached, "{through:?}");
    assert_posture(&through, Posture::Diagonal);
    let mut wide = fits.clone();
    wide.width_nm = 300_000;
    let blocked = s.plan_route(&query(&s), &wide, DEFAULT_BUDGET, &|| false).unwrap();
    let Outcome::Blocked { last_legal } = blocked.outcome else { panic!("{blocked:?}") };
    assert_eq!(blocked.points.last(), Some(&last_legal));
    assert!(last_legal.x_nm < 10_000_000, "{blocked:?}");
    assert!(blocked.blocker.is_some());
    let mut committed = Session::default();
    committed.open_snapshot(s.snapshot().unwrap());
    commit_and_agree(&mut committed, &through, layer, 200_000);
    if blocked.points.len() >= 2 {
        commit_and_agree(&mut s, &blocked, layer, 300_000);
    }
}

/// When the cheaper side of an obstacle leads into a dead end, the walk goes back and round
/// its other side instead of reporting the route blocked.
#[test]
fn a_dead_end_on_the_cheaper_side_is_walked_round_the_other_way() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    add(
        &mut s,
        crate::ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[p(0, 0),p(20_000_000, 0),p(20_000_000, 10_000_000),p(0, 10_000_000)]}),
    );
    let layer = copper_layers(&s)[0];
    // A large via whose track runs straight to the top edge. Going over the via is cheaper to a
    // target just above the head's line, but the track closes that way at the board edge.
    add(&mut s, ADD_VIA, json!({"at":p(10_000_000, 5_000_000),"via_diameter_nm":1_700_000,"via_drill_nm":800_000}));
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":[p(10_000_000, 5_000_000),p(10_000_000, 0)]}));
    let plan = plan(&s, &request(&s, p(2_000_000, 5_000_000), p(18_000_000, 4_600_000)));
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.points.iter().any(|p| p.y_nm > 5_600_000), "goes under the via: {plan:?}");
    assert_posture(&plan, Posture::Diagonal);
    commit_and_agree(&mut s, &plan, layer, WIDTH);
}

/// A target enclosed by other copper is a dead end: the route is blocked at a legal point and
/// the legal prefix commits cleanly.
#[test]
fn a_dead_end_is_blocked_at_the_last_legal_point() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    let ring =
        [p(10_000_000, 20_000_000), p(14_000_000, 20_000_000), p(14_000_000, 24_000_000), p(10_000_000, 24_000_000), p(10_000_000, 20_000_000)];
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":ring}));
    let plan = plan(&s, &request(&s, p(2_000_000, 22_000_000), p(12_000_000, 22_000_000)));
    let Outcome::Blocked { last_legal } = plan.outcome else { panic!("{plan:?}") };
    assert_eq!(plan.points.last(), Some(&last_legal));
    assert!(plan.blocker.is_some());
    let inside = (10_000_000..=14_000_000).contains(&last_legal.x_nm) && (20_000_000..=24_000_000).contains(&last_legal.y_nm);
    assert!(!inside, "{plan:?}");
    commit_and_agree(&mut s, &plan, layer, WIDTH);
}

/// The board edge stops a route exactly where its edge clearance is met, naming no copper.
#[test]
fn the_board_edge_stops_a_route_at_its_edge_clearance() {
    let mut s = board();
    let plan = plan(&s, &request(&s, p(5_000_000, 30_000_000), p(5_000_000, 40_000_000)));
    let edge = 35_000_000 - 300_000 - WIDTH / 2;
    assert_eq!(plan.outcome, Outcome::Blocked { last_legal: p(5_000_000, edge) }, "{plan:?}");
    assert_eq!(plan.blocker, None);
    let layer = copper_layers(&s)[0];
    commit_and_agree(&mut s, &plan, layer, WIDTH);
}

/// A closed contour inside the board is a cut-out. Its edge stops a route at the edge
/// clearance, as the outer board edge does, so no route passes through it; and a route that
/// would start inside the cut-out is blocked where it starts, because that is off the board.
#[test]
fn a_board_cut_out_stops_routes_and_cannot_start_one() {
    let mut s = board();
    outline_square(&mut s, 5, 15, 10);
    let across = plan(&s, &request(&s, p(2_000_000, 20_000_000), p(18_000_000, 20_000_000)));
    let Outcome::Blocked { last_legal } = across.outcome else { panic!("{across:?}") };
    let edge = 5_000_000 - 300_000 - WIDTH / 2;
    assert_eq!(last_legal.y_nm, 20_000_000, "{across:?}");
    assert!((edge - 10..=edge).contains(&last_legal.x_nm), "{across:?}");
    assert_eq!(across.blocker, None);
    let layer = copper_layers(&s)[0];
    let head = p(10_000_000, 20_000_000);
    let inside = plan(&s, &request(&s, head, p(2_000_000, 20_000_000)));
    assert_eq!(inside.outcome, Outcome::Blocked { last_legal: head }, "{inside:?}");
    assert_eq!(inside.points, vec![head]);
    commit_and_agree(&mut s, &across, layer, WIDTH);
}

/// Overlapping closed outlines are one board without cut-outs: a route in the area two of them
/// share is on the board and reaches its target, as it did before cut-outs existed.
#[test]
fn a_route_in_overlapping_outlines_is_on_the_board() {
    let mut s = board();
    outline_square(&mut s, 20, 10, 15);
    let layer = copper_layers(&s)[0];
    let shared = plan(&s, &request(&s, p(21_000_000, 15_000_000), p(24_000_000, 15_000_000)));
    assert_eq!(shared.outcome, Outcome::Reached, "{shared:?}");
    commit_and_agree(&mut s, &shared, layer, WIDTH);
}

/// A disjoint cut-out still blocks routing containment even when two other closed Board Outlines
/// overlap elsewhere on the board: routes cannot start inside or cross the cut-out, while routes
/// in the overlapping board area remain legal.
#[test]
fn a_cut_out_away_from_overlapping_outlines_still_blocks_routes() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, 5, 15, 10);
    outline_square(&mut s, 25, -5, 20);

    let head = p(8_000_000, 20_000_000);
    let inside = plan(&s, &request(&s, head, p(12_000_000, 20_000_000)));
    assert_eq!(inside.outcome, Outcome::Blocked { last_legal: head }, "{inside:?}");
    assert_eq!(inside.points, vec![head]);

    let across = plan(&s, &request(&s, p(2_000_000, 20_000_000), p(18_000_000, 20_000_000)));
    let Outcome::Blocked { last_legal } = across.outcome else { panic!("{across:?}") };
    let edge = 5_000_000 - 300_000 - WIDTH / 2;
    assert_eq!(last_legal.y_nm, 20_000_000, "{across:?}");
    assert!((edge - 10..=edge).contains(&last_legal.x_nm), "{across:?}");

    let shared = plan(&s, &request(&s, p(28_000_000, 10_000_000), p(32_000_000, 10_000_000)));
    assert_eq!(shared.outcome, Outcome::Reached, "{shared:?}");
}

/// Locked copper is an obstacle like any other: planning edits nothing, the route goes round,
/// and the committed route leaves the locked track's geometry and lock untouched.
#[test]
fn locked_copper_stays_unchanged() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":[p(4_000_000, 16_000_000),p(4_000_000, 22_000_000)]}));
    let locked = view(&s).tracks()[0].id;
    let board = view(&s).target.board;
    add(&mut s, SET_COPPER_LOCKED, json!({"board":board,"tracks":[locked],"locked":true}));
    let before = view(&s).tracks()[0].clone();
    let (bytes, revision) = (encode_documents(s.snapshot().unwrap()).unwrap(), s.revision());
    let plan = plan(&s, &request(&s, p(1_000_000, 19_000_000), p(7_000_000, 19_000_000)));
    assert_eq!((encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (bytes, revision), "planning edits nothing");
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    commit_and_agree(&mut s, &plan, layer, WIDTH);
    let after = view(&s).tracks().iter().find(|t| t.id == locked).unwrap().clone();
    assert_eq!(after, before);
    assert!(after.locked);
}

/// The same request over the same board gives the same plan, from a reused or fresh query and
/// from a reopened copy of the project.
#[test]
fn plans_are_deterministic() {
    let s = board();
    let r = request(&s, pad(&s, "footprint-8", "1"), pad(&s, "footprint-11", "1"));
    let first = plan(&s, &r);
    assert_eq!(first.outcome, Outcome::Reached, "{first:?}");
    let q = query(&s);
    assert_eq!(s.plan_route(&q, &r, DEFAULT_BUDGET, &|| false).unwrap(), first);
    assert_eq!(s.plan_route(&q, &r, DEFAULT_BUDGET, &|| false).unwrap(), first);
    let mut reopened = Session::default();
    reopened.open_snapshot(s.snapshot().unwrap());
    assert_eq!(plan(&reopened, &r), first);
}

/// No budget is ever exceeded; a budget too small to finish reports an incomplete plan with
/// nothing to add, and a larger budget reaches the target.
#[test]
fn the_probe_budget_is_never_exceeded() {
    let s = board();
    let r = request(&s, pad(&s, "footprint-6", "2"), pad(&s, "footprint-8", "2"));
    let q = query(&s);
    let mut incomplete = 0;
    for budget in [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144] {
        let plan = s.plan_route(&q, &r, budget, &|| false).unwrap();
        assert!(plan.probes <= budget, "{budget}: {plan:?}");
        if plan.outcome == Outcome::Incomplete {
            incomplete += 1;
            assert_eq!(plan.points, vec![r.head]);
        }
    }
    assert!(incomplete > 0);
    assert_eq!(s.plan_route(&q, &r, DEFAULT_BUDGET, &|| false).unwrap().outcome, Outcome::Reached);
    assert!(s.plan_route(&q, &r, 0, &|| false).is_err());
    assert!(s.plan_route(&q, &r, MAX_BUDGET + 1, &|| false).is_err());
}

/// A query captured before an edit, Undo or reopen gives a stale outcome without probing, and
/// a raised cancellation flag stops before the first probe.
#[test]
fn stale_queries_and_cancellation_plan_nothing() {
    let mut s = board();
    let r = request(&s, p(1_000_000, 10_000_000), p(7_000_000, 10_000_000));
    let q = query(&s);
    let canceled = s.plan_route(&q, &r, DEFAULT_BUDGET, &|| true).unwrap();
    assert_eq!((canceled.outcome, canceled.probes, canceled.points.clone()), (Outcome::Canceled, 0, vec![r.head]));
    add(&mut s, ADD_VIA, json!({"at":p(4_000_000, 10_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let stale = s.plan_route(&q, &r, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!((stale.outcome, stale.probes, stale.points.len()), (Outcome::Stale, 0, 0));
    let current = query(&s);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.plan_route(&current, &r, DEFAULT_BUDGET, &|| false).unwrap().outcome, Outcome::Stale);
}

/// A still-legal previous result is kept as is; when the target moves, the route stays on the
/// previous side unless the other side is markedly shorter.
#[test]
fn previous_results_keep_the_route_stable() {
    let mut s = board();
    add(&mut s, ADD_VIA, json!({"at":p(4_000_000, 10_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let above = |plan: &Plan| plan.points.iter().any(|p| p.y_nm > 10_500_000);
    let below = |plan: &Plan| plan.points.iter().any(|p| p.y_nm < 9_500_000);
    let low = plan(&s, &request(&s, p(1_000_000, 10_000_000), p(7_000_000, 9_900_000)));
    let high = plan(&s, &request(&s, p(1_000_000, 10_000_000), p(7_000_000, 10_100_000)));
    assert_eq!((low.outcome, high.outcome), (Outcome::Reached, Outcome::Reached));
    assert!(below(&low) && !above(&low), "{low:?}");
    assert!(above(&high) && !below(&high), "{high:?}");
    let mut moved = request(&s, p(1_000_000, 10_000_000), p(7_000_000, 10_100_000));
    moved.previous = low.points.clone();
    let kept = plan(&s, &moved);
    assert_eq!(kept.outcome, Outcome::Reached);
    assert!(below(&kept) && !above(&kept), "{kept:?}");
    let mut same = request(&s, p(1_000_000, 10_000_000), p(7_000_000, 9_900_000));
    same.previous = low.points.clone();
    let reused = plan(&s, &same);
    assert_eq!(reused.points, low.points);
    assert_eq!(reused.probes, low.points.len(), "an unchanged plan only re-confirms its head and legs");
}

/// The command plans with the board's preferred width, edits nothing, refuses a foreign layer
/// and reports a stale outcome for an old revision; its points commit through `pcb.add_tracks`.
#[test]
fn the_command_plans_without_editing_and_feeds_add_tracks() {
    let mut s = board();
    let (head, target) = (pad(&s, "footprint-6", "2"), pad(&s, "footprint-8", "2"));
    let layer = copper_layers(&s)[0];
    let (bytes, revision) = (encode_documents(s.snapshot().unwrap()).unwrap(), s.revision());
    let params = json!({"from":head,"to":target,"layer":layer});
    let response = s.execute(PLAN_ROUTE, &params).unwrap();
    assert_eq!((&encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (&bytes, revision));
    let planned = &response["route_plan"];
    assert_eq!((planned["outcome"]["kind"].as_str(), planned["width_nm"].as_i64()), (Some("reached"), Some(WIDTH)));
    assert_eq!(s.apply(PLAN_ROUTE, &params).unwrap(), revision);
    assert!(s.execute(PLAN_ROUTE, &json!({"from":head,"to":target,"layer":uuid::Uuid::from_u128(7)})).is_err());
    assert!(s.execute(PLAN_ROUTE, &json!({"from":head,"to":target,"layer":layer,"posture":"free"})).is_err());
    for expected in [revision - 1, revision + 1] {
        let stale = json!({"from":head,"to":target,"layer":layer,"expected_revision":expected});
        let response = s.execute(PLAN_ROUTE, &stale).unwrap();
        assert_eq!(response["route_plan"]["outcome"]["kind"], "stale");
        assert_eq!(s.apply(PLAN_ROUTE, &stale).unwrap(), revision);
    }
    let error = s.execute(PLAN_ROUTE, &json!({"from":head,"to":target,"layer":layer,"expected_revision":"old"})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert!(error.to_string().contains("`expected_revision`"), "{error}");
    assert_eq!((&encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (&bytes, revision));
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":planned["width_nm"],"points":planned["points"]}));
    assert_eq!(s.revision(), revision + 1, "one undo step");
}

/// Board minimums apply to both the command's explicit operand and direct captured requests;
/// omitted widths still select the authored preference and neither refusal edits the project.
#[test]
fn board_minimum_width_is_enforced_for_command_and_pure_planner() {
    let mut s = board();
    let board = view(&s).target.board;
    add(
        &mut s,
        crate::board::rules::SET_RULES,
        json!({"board":board,"rules":crate::board::rules::Values { min_track_width_nm:500000, preferred_track_width_nm:600000,..Default::default() }}),
    );
    let mut r = request(&s, p(1_000_000, 15_000_000), p(7_000_000, 15_000_000));
    r.width_nm = 100_000;
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let params = json!({"from":r.head,"to":r.target,"layer":r.layer,"width_nm":r.width_nm});
    assert!(matches!(s.execute(PLAN_ROUTE, &params), Err(CommandError::InvalidParams(_))));
    assert!(matches!(walkaround(&query(&s), &r, DEFAULT_BUDGET, &|| false), Err(CommandError::InvalidParams(_))));
    let preferred = s.execute(PLAN_ROUTE, &json!({"from":r.head,"to":r.target,"layer":r.layer})).unwrap();
    assert_eq!(preferred["route_plan"]["width_nm"], 600000);
    assert_eq!(preferred["route_plan"]["outcome"]["kind"], "reached");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Empty and head-only outputs round-trip as continuity hints, while malformed coordinates,
/// excess vertices and singleton add_tracks paths retain their original validation failures.
#[test]
fn previous_accepts_empty_and_singleton_results_without_weakening_track_paths() {
    let mut s = board();
    let r = request(&s, p(1_000_000, 15_000_000), p(7_000_000, 15_000_000));
    let base = json!({"from":r.head,"to":r.target,"layer":r.layer});
    let incomplete = s.execute(PLAN_ROUTE, &json!({"from":r.head,"to":r.target,"layer":r.layer,"budget":1})).unwrap();
    assert_eq!(incomplete["route_plan"]["outcome"]["kind"], "incomplete");
    for previous in [json!([]), incomplete["route_plan"]["points"].clone()] {
        let mut params = base.clone();
        params["previous"] = previous;
        assert_eq!(s.execute(PLAN_ROUTE, &params).unwrap()["route_plan"]["outcome"]["kind"], "reached");
    }
    for previous in [json!([{"x_nm":i64::MAX,"y_nm":0}]), json!(vec![r.head; 257]), json!([{"x_nm":0}])] {
        let mut params = base.clone();
        params["previous"] = previous;
        assert!(s.execute(PLAN_ROUTE, &params).is_err());
    }
    assert!(s.apply(ADD_TRACKS, &json!({"layer":r.layer,"width_nm":WIDTH,"points":[r.head],"expected_revision":s.revision()})).is_err());
}

/// Two route legs individually touch different accepted nets away from their common elbow.
/// Previous-plan reuse and a fresh search must validate their connected membership together.
#[test]
fn free_space_routes_cannot_bridge_nets_on_different_legs() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    let a = pad(&s, "footprint-6", "2");
    let b = pad(&s, "footprint-8", "1");
    // Extend accepted copper down to well-separated points in free board space.
    let contact_a = p(a.x_nm, 12_000_000);
    let contact_b = p(0, 18_000_000);
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":[a,contact_a]}));
    add(
        &mut s,
        ADD_TRACKS,
        json!({"layer":layer,"width_nm":WIDTH,"points":[b,p(b.x_nm,6_000_000),p(-2_000_000,6_000_000),p(-2_000_000,18_000_000),contact_b]}),
    );
    let head = p(contact_a.x_nm + 3_000_000, contact_a.y_nm);
    let elbow = p(contact_b.x_nm, contact_a.y_nm);
    let target = p(contact_b.x_nm, contact_b.y_nm + 2_000_000);
    let previous = vec![head, elbow, target];
    let q = query(&s);
    for leg in previous.windows(2) {
        let result = q.probe(&Contour::segment(leg[0], leg[1], WIDTH).unwrap(), &[layer], None).unwrap();
        assert!(!result.decisions.iter().any(|d| d.conflicting_nets), "each independent leg misses the short");
    }
    for continuity in [Vec::new(), previous.clone()] {
        let mut r = request(&s, head, target);
        r.posture = Posture::Orthogonal;
        r.previous = continuity;
        let planned = plan(&s, &r);
        assert_ne!(planned.points, previous, "must not reuse the shorting path");
        if planned.points.len() >= 2 {
            let mut copy = Session::default();
            copy.open_snapshot(s.snapshot().unwrap());
            commit_and_agree(&mut copy, &planned, layer, WIDTH);
        }
    }
}

/// A sequence of separate obstacles exhausts the walk bound even with ample probe budget.
/// Exhaustion must discard partial geometry rather than certify it as a blocked prefix.
#[test]
fn obstacle_search_exhaustion_returns_head_only_incomplete() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    // The diameters grow from either end so both bounded search directions must
    // encounter more hulls than one walk permits.
    for i in 1..=60 {
        add(&mut s, ADD_VIA, json!({"at":p(i*10_000_000, 0),"via_diameter_nm":600000+i.min(61-i)*200000,"via_drill_nm":300000}));
    }
    let r = request(&s, p(0, 0), p(615_000_000, 0));
    let planned = s.plan_route(&query(&s), &r, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(planned.outcome, Outcome::Incomplete, "{planned:?}");
    assert_eq!(planned.points, vec![r.head]);
    assert_eq!(planned.blocker, None);
    assert!(planned.probes < MAX_BUDGET, "search limit rather than probe budget");
}

/// A contact on a later leg gives the whole route its class requirements, including earlier
/// legs near unrelated copper. Discarded previous-plan contacts cannot remain in search state.
#[test]
fn later_class_contact_revalidates_earlier_clearance_and_width() {
    for (minimum, clearance) in [(100_000, 1_000_000), (400_000, 200_000)] {
        let mut s = board();
        let layer = copper_layers(&s)[0];
        let b = pad(&s, "footprint-8", "1");
        let target = view(&s).net_class_target_for_copper("footprint-8:1").unwrap().unwrap();
        add(
            &mut s,
            crate::net_classes::CREATE,
            json!({"name":"Late contact","rules":{
            "clearance_nm":clearance,"min_track_width_nm":minimum,"preferred_track_width_nm":500000}}),
        );
        let class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Late contact").unwrap().id;
        add(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
        // Approach the later route vertically from outside its elbow, then return to it.
        let contact = p(0, 18_000_000);
        add(
            &mut s,
            ADD_TRACKS,
            json!({"layer":layer,"width_nm":500000,"points":[b,p(b.x_nm,6_000_000),p(-2_000_000,6_000_000),p(-2_000_000,18_000_000),contact]}),
        );
        add(&mut s, ADD_VIA, json!({"at":p(4_000_000,12_700_000),"via_diameter_nm":600000,"via_drill_nm":300000}));
        let mut r = request(&s, p(20_000_000, 12_000_000), p(0, 20_000_000));
        r.posture = Posture::Orthogonal;
        r.previous = vec![r.head, p(0, r.head.y_nm), r.target];
        let old = r.previous.clone();
        let planned = plan(&s, &r);
        assert_ne!(planned.points, old, "{minimum} / {clearance}: {planned:?}");
        if planned.points.len() >= 2 {
            commit_and_agree(&mut s, &planned, layer, WIDTH);
        }
    }
}

/// Direct Rust clients get the same bounded previous hints as command clients, before side
/// arithmetic, cancellation or a probe. Empty and bounded singleton hints remain valid.
#[test]
fn direct_planner_validates_previous_hints_before_using_them() {
    let s = board();
    let q = query(&s);
    let mut r = request(&s, p(-1, 0), p(-1, 1));
    let cancellations = std::cell::Cell::new(0);
    let cancel = || {
        cancellations.set(cancellations.get() + 1);
        false
    };
    for previous in [vec![p(i64::MAX, 0)], vec![p(i64::MIN, 0)], vec![r.head; 257]] {
        r.previous = previous;
        assert!(matches!(walkaround(&q, &r, DEFAULT_BUDGET, &cancel), Err(CommandError::InvalidParams(_))));
        assert_eq!(cancellations.get(), 0);
    }
    for previous in [Vec::new(), vec![r.head]] {
        r.previous = previous;
        assert_eq!(walkaround(&q, &r, DEFAULT_BUDGET, &|| false).unwrap().outcome, Outcome::Reached);
    }
}

/// A new unknown-net obstacle invalidates a previous route rather than becoming an implicitly
/// authorized island. Head-contact islands retain their existing departure exemption.
#[test]
fn previous_route_goes_around_new_unconnected_copper() {
    for via in [false, true] {
        let mut s = board();
        let mut r = request(&s, p(1_000_000, 15_000_000), p(7_000_000, 15_000_000));
        let first = plan(&s, &r);
        assert_eq!(first.outcome, Outcome::Reached);
        assert_eq!(first.points, vec![r.head, r.target]);
        if via {
            add(&mut s, ADD_VIA, json!({"at":p(4_000_000,15_000_000),"via_diameter_nm":600000,"via_drill_nm":300000}));
        } else {
            add(&mut s, ADD_TRACKS, json!({"layer":r.layer,"width_nm":WIDTH,"points":[p(4_000_000,14_000_000),p(4_000_000,16_000_000)]}));
        }
        let obstacle = query(&s)
            .objects()
            .iter()
            .find(|o| o.contour.gap(&Contour::capsule(p(4_000_000, 15_000_000), p(4_000_000, 15_000_000), 0.)) <= 0.)
            .unwrap()
            .name
            .clone();
        r.previous = first.points;
        let replanned = plan(&s, &r);
        assert_eq!(replanned.outcome, Outcome::Reached, "{replanned:?}");
        assert_ne!(replanned.points, r.previous, "must not authorize new copper by crossing it");
        assert!(gap_to(&s, &replanned, &obstacle) >= 200000.);
        commit_and_agree(&mut s, &replanned, r.layer, r.width_nm);
    }
}

/// Two command-placed 0805s; the facing pads leave 0.25 mm of unoccupied copper span.
fn neck_down_board(min_track_width_nm: i64, clearance_nm: i64) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for (i, x) in [-1_575_000, 1_575_000].into_iter().enumerate() {
        add(&mut s, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":(i as i64) * 10_000_000,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        add(&mut s, crate::PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0805","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":0}));
    }
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let board = view(&s).target.board;
    add(
        &mut s,
        crate::SET_RULES,
        json!({"board":board,"rules":crate::board::rules::Values {
            clearance_nm, min_track_width_nm, preferred_track_width_nm:300_000, ..Default::default()
        }}),
    );
    s
}

/// At exact clearance on both pads, report only the constrained leg; widening the path one
/// nanometre earlier or later would clip a rounded pad corner. The three legs are a single edit.
#[test]
fn command_necks_down_only_through_the_two_pad_gap() {
    let mut s = neck_down_board(200_000, 25_000);
    let rev = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = copper_layers(&s)[0];
    let (from, to) = (p(0, -3_000_000), p(0, 3_000_000));
    let params = json!({"layer":layer,"from":from,"to":to,"expected_revision":rev});
    let report = s.execute(PLAN_ROUTE, &params).unwrap();
    assert_eq!(report["route_plan"]["narrowed"], json!({"index":1,"width_nm":200_000}));
    let mut req = request(&s, from, to);
    req.width_nm = 300_000;
    let planned = plan(&s, &req);
    assert_eq!(planned.outcome, Outcome::Reached);
    assert_eq!(planned.points, vec![from, p(0, -684_351), p(0, 684_351), to]);
    assert_eq!(report["route_plan"]["points"], json!(planned.points));
    let mut reverse = request(&s, to, from);
    reverse.width_nm = req.width_nm;
    assert_eq!(plan(&s, &reverse).points, planned.points.iter().copied().rev().collect::<Vec<_>>());
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let after = commit_and_agree(&mut s, &planned, layer, req.width_nm);
    assert_eq!(after.len(), 3);
    let mut widths: Vec<_> = view(&s).tracks().iter().map(|track| (track.start.y_nm, track.width_nm)).collect();
    widths.sort_unstable();
    assert_eq!(widths.into_iter().map(|(_, width)| width).collect::<Vec<_>>(), vec![300_000, 200_000, 300_000]);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// No narrowing is reported when the preferred width already clears, the minimum no longer
/// fits by one nanometre per edge, or the caller cannot afford the extra probes.
#[test]
fn command_neck_down_does_not_relax_clearance_or_the_minimum() {
    for (min, clearance, width, budget) in [
        (200_000, 25_000, 200_000, DEFAULT_BUDGET),
        (200_000, 25_001, 300_000, DEFAULT_BUDGET),
        (200_001, 25_000, 300_000, DEFAULT_BUDGET),
        (200_000, 25_000, 300_000, 1),
    ] {
        let mut s = neck_down_board(min, clearance);
        let layer = copper_layers(&s)[0];
        let response =
            s.execute(PLAN_ROUTE, &json!({"layer":layer,"from":p(0,-3_000_000),"to":p(0,3_000_000),"width_nm":width,"budget":budget})).unwrap();
        assert!(response["route_plan"].get("narrowed").is_none());
        assert!(response["route_plan"]["probes"].as_u64().unwrap() <= budget as u64);
    }
}

/// Two 0805 gap pads plus two endpoint 0805s whose pads at `(0, +-3 mm)` share a classed net.
/// An optional second net class raises clearance on the left gap pad.
fn classed_neck_down_board(
    board_min_nm: i64,
    board_clearance_nm: i64,
    route_class_min_nm: i64,
    route_class_clearance_nm: i64,
    gap_pad_clearance_nm: Option<i64>,
) -> (Session, Point, Point) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for (i, (x, y)) in [(-1_575_000, 0), (1_575_000, 0), (-975_000, -3_000_000), (-975_000, 3_000_000)].into_iter().enumerate() {
        add(&mut s, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":(i as i64) * 10_160_000}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        add(&mut s, crate::PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0805","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":y}));
        symbols.push(symbol);
    }
    add(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[2],"terminal":"2"},"to":{"symbol":symbols[3],"terminal":"2"}}));
    if gap_pad_clearance_nm.is_some() {
        add(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    }
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    add(&mut s, crate::board::update::INITIALIZE_BASELINE, json!({}));
    let board = view(&s).target.board;
    add(
        &mut s,
        crate::SET_RULES,
        json!({"board":board,"rules":crate::board::rules::Values {
            clearance_nm: board_clearance_nm, min_track_width_nm: board_min_nm, preferred_track_width_nm: 300_000, ..Default::default()
        }}),
    );
    let (from, to) = (p(0, -3_000_000), p(0, 3_000_000));
    let footprint_with_pad2 =
        |s: &Session, at: Point| view(s).footprints().find(|fp| fp.pads.iter().any(|pad| pad.number == "2" && pad.center == at)).unwrap().id;
    let route_fp = footprint_with_pad2(&s, from);
    let route_target = view(&s).net_class_target_for_copper(&format!("{route_fp}:2")).unwrap().unwrap();
    add(
        &mut s,
        crate::net_classes::CREATE,
        json!({"name":"Route class","rules":{
            "clearance_nm":route_class_clearance_nm,
            "min_track_width_nm":route_class_min_nm,
            "preferred_track_width_nm":route_class_min_nm.max(300_000)
        }}),
    );
    let route_class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Route class").unwrap().id;
    add(&mut s, crate::nets::SET_CLASSES, json!({"target":route_target,"classes":[route_class]}));
    if let Some(gap_clearance) = gap_pad_clearance_nm {
        let gap_fp = footprint_with_pad2(&s, p(-600_000, 0));
        let gap_target = view(&s).net_class_target_for_copper(&format!("{gap_fp}:2")).unwrap().unwrap();
        add(
            &mut s,
            crate::net_classes::CREATE,
            json!({"name":"Gap pad class","rules":{
                "clearance_nm":gap_clearance,
                "min_track_width_nm":board_min_nm,
                "preferred_track_width_nm":300_000
            }}),
        );
        let gap_class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Gap pad class").unwrap().id;
        add(&mut s, crate::nets::SET_CLASSES, json!({"target":gap_target,"classes":[gap_class]}));
    }
    (s, from, to)
}

/// Neck-down on a classed net respects the net class minimum width and clearance rather than
/// falling back to the board minimum, and refuses narrowing when class rules exclude it.
#[test]
fn command_neck_down_obeys_net_class_minimum_and_clearance() {
    let (fixture, from, to) = classed_neck_down_board(150_000, 25_000, 200_000, 25_000, None);
    let mut s = Session::default();
    s.open_snapshot(fixture.snapshot().unwrap());
    let rev = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = copper_layers(&s)[0];

    let report = s.execute(PLAN_ROUTE, &json!({"layer":layer,"from":from,"to":to,"width_nm":300_000,"expected_revision":rev})).unwrap();
    assert_eq!(report["route_plan"]["outcome"]["kind"], "reached");
    assert_eq!(report["route_plan"]["narrowed"], json!({"index":1,"width_nm":200_000}));
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // The board minimum (150_000) is below the route net's class minimum (200_000), so a raw add
    // must be refused without changing the board, revision, or empty Undo history.
    let points = report["route_plan"]["points"].clone();
    assert_eq!(points.as_array().unwrap().len(), 4);
    let prior_ids: BTreeSet<_> = view(&s).tracks().iter().map(|track| track.id).collect();
    let board_min = json!({"layer":layer,"points":points,"segment_widths_nm":[300_000,150_000,300_000],"expected_revision":rev});
    assert!(s.execute(ADD_TRACKS, &board_min).is_err());
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert!(s.apply("edit.undo", &Value::Null).is_err());

    // Committing the planner's class-minimum narrowed leg succeeds, passes DRC/exhaustive pairs,
    // round-trips bytes, and Undo restores the exact pre-edit bytes.
    s.execute(ADD_TRACKS, &json!({"layer":layer,"points":points,"segment_widths_nm":[300_000,200_000,300_000],"expected_revision":rev})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    let added: BTreeSet<String> = view(&s).tracks().iter().filter(|track| !prior_ids.contains(&track.id)).map(|track| track.id.to_string()).collect();
    assert_eq!(added.len(), 3);
    let mut widths: Vec<_> = view(&s).tracks().iter().map(|track| (track.start.y_nm, track.width_nm)).collect();
    widths.sort_unstable();
    assert_eq!(widths.into_iter().map(|(_, width)| width).collect::<Vec<_>>(), vec![300_000, 200_000, 300_000]);
    let drc = view(&s).check_design(view(&s).effective_rules().values);
    for violation in &drc.violations {
        if matches!(violation.kind, Kind::Clearance | Kind::Short | Kind::EdgeClearance | Kind::OutsideBoard | Kind::TrackWidth) {
            assert!(!violation.items.iter().any(|item| added.contains(item)), "{violation:?}");
        }
    }
    let q = query(&s);
    for decision in &q.exhaustive_pairs().decisions {
        if decision.clearance_violation || decision.conflicting_nets {
            let first = decision.first.map(|i| q.objects()[i].name.as_str()).unwrap_or("");
            let second = q.objects()[decision.second].name.as_str();
            assert!(!added.contains(first) && !added.contains(second), "{first} / {second}");
        }
    }
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // No narrowing when the class minimum >= requested width, class minimum exceeds the gap by
    // 1 nm, the routed net's class clearance exceeds the gap, or a gap pad's class clearance does.
    for (class_min, class_clearance, gap_pad_clearance, width) in [
        (300_000, 25_000, None, 300_000),
        (200_001, 25_000, None, 300_000),
        (200_000, 25_001, None, 300_000),
        (200_000, 25_000, Some(25_001), 300_000),
    ] {
        let (fixture, from, to) = classed_neck_down_board(150_000, 25_000, class_min, class_clearance, gap_pad_clearance);
        let mut s = Session::default();
        s.open_snapshot(fixture.snapshot().unwrap());
        let rev = s.revision();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let layer = copper_layers(&s)[0];
        let response = s.execute(PLAN_ROUTE, &json!({"layer":layer,"from":from,"to":to,"width_nm":width,"expected_revision":rev})).unwrap();
        assert!(
            response["route_plan"].get("narrowed").is_none(),
            "class_min={class_min} class_clearance={class_clearance} gap_pad_clearance={gap_pad_clearance:?}: {response}"
        );
        assert_eq!(s.revision(), rev);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// An explicit mixed-width route must have one width per leg, a current revision, and widths
/// at least the board minimum. Refusals leave the formerly empty editor history untouched.
#[test]
fn command_refuses_invalid_segment_widths_without_an_edit() {
    let fixture = neck_down_board(200_000, 25_000);
    let mut s = Session::default();
    s.open_snapshot(fixture.snapshot().unwrap());
    let revision = s.revision();
    let layer = copper_layers(&s)[0];
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let points = [p(0, -3_000_000), p(0, -684_351), p(0, 684_351), p(0, 3_000_000)];
    for (widths, expected) in [
        (json!([300_000, 200_000]), Some(revision)),
        (json!([300_000, 199_999, 300_000]), Some(revision)),
        (json!([300_000, 200_000.5, 300_000]), Some(revision)),
        (json!([300_000, 200_000, 300_000]), Some(revision + 1)),
        (json!([300_000, 200_000, 300_000]), None),
    ] {
        let mut params = json!({"layer":layer,"points":points,"segment_widths_nm":widths});
        if let Some(expected) = expected {
            params["expected_revision"] = json!(expected);
        }
        assert!(s.execute(ADD_TRACKS, &params).is_err());
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
    assert!(s.apply("edit.undo", &Value::Null).is_err());
    s.execute(ADD_TRACKS, &json!({"layer":layer,"points":points,"segment_widths_nm":[300_000,200_000.0,300_000],"expected_revision":revision}))
        .unwrap();
    assert!(view(&s).tracks().iter().any(|track| track.width_nm == 200_000));
}

/// Shared cases used by the Draft 2020-12 validator and the real edit command.
#[test]
fn command_segment_width_arity_matches_schema_cases() {
    let cases: Value = serde_json::from_str(include_str!("../../../../../scripts/add_tracks_width_cases.json")).unwrap();
    let fixture = neck_down_board(200_000, 25_000);
    for case in cases.as_array().unwrap() {
        let mut s = Session::default();
        s.open_snapshot(fixture.snapshot().unwrap());
        let revision = s.revision();
        let layer = copper_layers(&s)[0];
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let points: Vec<_> = (0..case["points"].as_i64().unwrap()).map(|i| p(i * 1_000_000, 10_000_000)).collect();
        let mut params = json!({"layer":layer,"points":points,"expected_revision":revision});
        if let Some(count) = case["widths"].as_u64() {
            params["segment_widths_nm"] = Value::Array(vec![case.get("width").cloned().unwrap_or(json!(200_000)); count as usize]);
        }
        if case["omit_revision"] == true {
            params.as_object_mut().unwrap().remove("expected_revision");
        }
        let result = s.execute(ADD_TRACKS, &params);
        if case["valid"] == true {
            assert!(result.is_ok(), "{case}: {result:?}");
            assert_eq!(view(&s).tracks().len(), points.len() - 1);
            assert_eq!(s.revision(), revision + 1);
            s.apply("edit.undo", &Value::Null).unwrap();
        } else {
            assert!(matches!(result, Err(CommandError::InvalidParams(_))), "{case}: {result:?}");
            assert_eq!(s.revision(), revision);
            assert!(s.apply("edit.undo", &Value::Null).is_err());
        }
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Planner certification and a fresh revision on an ordinary raw edit are distinct.
#[test]
fn command_raw_mixed_width_add_is_not_a_clearance_certificate() {
    // 4 nm beyond the 25 µm gap: past the design check's rounding slack.
    let fixture = neck_down_board(200_000, 25_004);
    let mut s = Session::default();
    s.open_snapshot(fixture.snapshot().unwrap());
    let rev = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = copper_layers(&s)[0];
    let points = [p(0, -3_000_000), p(0, -684_351), p(0, 684_351), p(0, 3_000_000)];
    let planned = s.execute(PLAN_ROUTE, &json!({"layer":layer,"from":points[0],"to":points[3],"width_nm":300_000,"expected_revision":rev})).unwrap();
    assert!(planned["route_plan"].get("narrowed").is_none());
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert!(s.apply("edit.undo", &Value::Null).is_err());

    s.execute(ADD_TRACKS, &json!({"layer":layer,"points":points,"segment_widths_nm":[300_000,200_000,300_000],"expected_revision":rev})).unwrap();
    let board = view(&s);
    let middle = board.tracks().iter().find(|track| track.width_nm == 200_000).unwrap().id.to_string();
    let drc = board.check_design(board.effective_rules().values);
    assert!(drc.violations.iter().any(|v| v.kind == Kind::Clearance && v.items.contains(&middle)));
    assert!(!drc.violations.iter().any(|v| v.kind == Kind::Short && v.items.contains(&middle)));
    assert_eq!(s.revision(), rev + 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Failed neck-down attempts stay inside one eighth of the remaining budget (capped at 128)
/// and skip completely on tighter budgets so ordinary detours are not starved.
#[test]
fn failed_neck_down_caps_budget_and_preserves_tight_detour() {
    let s = neck_down_board(200_000, 25_001);
    let q = query(&s);
    let mut req = request(&s, p(0, -3_000_000), p(0, 3_000_000));
    req.width_nm = 300_000;

    // On a tight budget where the 1/8 allowance cannot fit neck-down's worst-case probes,
    // neck-down is skipped with zero spend and ordinary walkaround reaches the target.
    let tight = s.plan_route(&q, &req, 100, &|| false).unwrap();
    assert_eq!(tight.outcome, Outcome::Reached, "{tight:?}");
    assert!(tight.narrowed.is_none());
    let at_exact = s.plan_route(&q, &req, tight.probes, &|| false).unwrap();
    assert_eq!(at_exact.outcome, Outcome::Reached, "{at_exact:?}");
    assert!(at_exact.narrowed.is_none());
    assert_eq!(at_exact.probes, tight.probes);

    // On a larger budget where neck-down runs and fails, its extra probes stay within
    // min((budget - 1) / 8, 128) and ordinary walkaround still reaches the target.
    let budget = 500;
    let allowance = ((budget - 1) / 8).min(128);
    let ample = s.plan_route(&q, &req, budget, &|| false).unwrap();
    assert_eq!(ample.outcome, Outcome::Reached, "{ample:?}");
    assert!(ample.narrowed.is_none());
    assert!(ample.probes <= budget);
    assert!(ample.probes <= tight.probes + allowance, "ample={} tight={} allowance={}", ample.probes, tight.probes, allowance);
}

/// A still-legal previous path is checked and kept before trying neck-down, preserving
/// full-width detours and avoiding an extra probe before previous-path confirmation.
#[test]
fn legal_previous_path_wins_before_neck_down() {
    let s = neck_down_board(200_000, 25_000);
    let q = query(&s);
    let (from, to) = (p(0, -3_000_000), p(0, 3_000_000));
    let detour = vec![from, p(-5_000_000, -3_000_000), p(-5_000_000, 3_000_000), to];
    let mut req = request(&s, from, to);
    req.width_nm = 300_000;
    req.previous = detour.clone();
    let kept = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(kept.outcome, Outcome::Reached, "{kept:?}");
    assert!(kept.narrowed.is_none());
    assert_eq!(kept.points, detour);

    // A 60-vertex straight previous path on a clear board fits in exactly 60 probes
    // (1 head probe + 59 leg probes) without spending an extra neck-down probe first.
    let mut clear = Session::default();
    clear.apply("project.new", &json!({"create_board":true})).unwrap();
    add(&mut clear, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let board = view(&clear).target.board;
    add(
        &mut clear,
        crate::SET_RULES,
        json!({"board":board,"rules":crate::board::rules::Values {
            min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, ..Default::default()
        }}),
    );
    let previous: Vec<_> = (0..60).map(|i| p(0, i * 100_000)).collect();
    let mut straight = request(&clear, *previous.first().unwrap(), *previous.last().unwrap());
    straight.width_nm = 300_000;
    straight.previous = previous.clone();
    let reused = clear.plan_route(&query(&clear), &straight, 60, &|| false).unwrap();
    assert_eq!(reused.outcome, Outcome::Reached, "{reused:?}");
    assert!(reused.narrowed.is_none());
    assert_eq!(reused.points, previous);
    assert_eq!(reused.probes, 60);
}

/// A continuation whose fixed prefix is narrower than the connected net's class minimum
/// cannot be reported as Reached by either neck-down or ordinary walkaround fallback.
#[test]
fn fixed_prefix_narrower_than_class_minimum_is_rejected_by_neck_down_and_fallback() {
    // Case 1: origin sits on the classed net (min 220_000) with a 200_000 nm fixed prefix.
    // Planning rejects it; raising the fixed prefix to 220_000 nm restores neck-down.
    let (mut fixture, from, to) = classed_neck_down_board(150_000, 15_000, 220_000, 15_000, None);
    let layer = copper_layers(&fixture)[0];
    let head = p(0, -1_400_000);
    let mut req = request(&fixture, head, to);
    req.width_nm = 300_000;
    req.origin = Some((from, layer));
    req.fixed = vec![FixedCopper::Segment { start: from, end: head, layer, width_nm: 200_000 }];
    let rejected = fixture.plan_route(&query(&fixture), &req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_ne!(rejected.outcome, Outcome::Reached, "{rejected:?}");
    assert!(rejected.narrowed.is_none());

    req.fixed = vec![FixedCopper::Segment { start: from, end: head, layer, width_nm: 220_000 }];
    let ok = fixture.plan_route(&query(&fixture), &req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(ok.outcome, Outcome::Reached, "{ok:?}");
    assert_eq!(ok.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));
    let mut ok_points = vec![from];
    ok_points.extend_from_slice(&ok.points);
    fixture
        .execute(
            ADD_TRACKS,
            &json!({
                "layer": layer,
                "points": ok_points,
                "segment_widths_nm": [220_000, 300_000, 220_000, 300_000],
                "expected_revision": fixture.revision()
            }),
        )
        .unwrap();

    // Case 2: origin and head start in free space (legal under board minimum 150_000) and only
    // contact the classed net (min 220_000) at the target pad boundary. Neither neck-down nor
    // ordinary walkaround may report Reached with a 200_000 nm fixed prefix; raising the prefix
    // to 220_000 nm restores neck-down and commits cleanly.
    let (mut s, _, pad_center) = classed_neck_down_board(150_000, 0, 220_000, 0, None);
    let layer = copper_layers(&s)[0];
    let bottom_edge_y = view(&s)
        .footprints()
        .flat_map(|fp| fp.pads)
        .find(|pad| pad.center == pad_center)
        .unwrap()
        .copper
        .unwrap()
        .iter()
        .map(|pt| pt.y_nm)
        .min()
        .unwrap();
    let tangent_to = p(0, bottom_edge_y - 150_000);
    let origin = p(0, -1_800_000);
    let head = p(0, -1_400_000);
    let mut continuation = request(&s, head, tangent_to);
    continuation.width_nm = 300_000;
    continuation.origin = Some((origin, layer));
    continuation.fixed = vec![FixedCopper::Segment { start: origin, end: head, layer, width_nm: 200_000 }];
    let blocked = s.plan_route(&query(&s), &continuation, DEFAULT_BUDGET, &|| false).unwrap();
    assert!(!blocked.start_blocked, "{blocked:?}");
    assert_ne!(blocked.outcome, Outcome::Reached, "{blocked:?}");
    assert!(blocked.narrowed.is_none());

    continuation.fixed = vec![FixedCopper::Segment { start: origin, end: head, layer, width_nm: 220_000 }];
    let reached = s.plan_route(&query(&s), &continuation, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(reached.outcome, Outcome::Reached, "{reached:?}");
    assert_eq!(reached.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));
    let mut points = vec![origin];
    points.extend_from_slice(&reached.points);
    assert!(
        s.execute(
            ADD_TRACKS,
            &json!({
                "layer": layer,
                "points": points,
                "segment_widths_nm": [200_000, 300_000, 220_000, 300_000],
                "expected_revision": s.revision()
            }),
        )
        .is_err()
    );
    s.execute(
        ADD_TRACKS,
        &json!({
            "layer": layer,
            "points": points,
            "segment_widths_nm": [220_000, 300_000, 220_000, 300_000],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
}

/// Fixed-prefix copper contacts (including interior segment contacts and joined vias) enter the
/// middle-leg class-minimum lookup, reject net conflicts, and never grant starting-contact
/// clearance exemptions to a free-space pickup.
#[test]
fn neck_down_includes_fixed_prefix_contacts_without_broadening_clearance_exemptions() {
    // Case 1: origin and all three provisional legs sit in free space; a classed pad (min 220_000)
    // touches only the interior of the 300_000 nm fixed-prefix segment. Middle leg must use
    // 220_000 (not board min 150_000) and commit cleanly.
    let (mut s, _, _) = classed_neck_down_board(150_000, 15_000, 220_000, 15_000, None);
    let front = copper_layers(&s)[0];
    let (origin, mid, head, to) = (p(0, -4_500_000), p(0, -3_000_000), p(0, -1_400_000), p(0, 1_400_000));
    let mut req = request(&s, head, to);
    req.width_nm = 300_000;
    req.origin = Some((origin, front));
    req.fixed = vec![FixedCopper::Segment { start: origin, end: head, layer: front, width_nm: 300_000 }];
    let plan = s.plan_route(&query(&s), &req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert_eq!(plan.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));
    let mut points = vec![origin];
    points.extend_from_slice(&plan.points);
    assert!(
        s.execute(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "points": points,
                "segment_widths_nm": [300_000, 300_000, 150_000, 300_000],
                "expected_revision": s.revision()
            }),
        )
        .is_err()
    );
    s.execute(
        ADD_TRACKS,
        &json!({
            "layer": front,
            "points": points,
            "segment_widths_nm": [300_000, 300_000, 220_000, 300_000],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let drc = view(&s).check_design(view(&s).effective_rules().values);
    assert!(!drc.violations.iter().any(|v| matches!(v.kind, Kind::TrackWidth | Kind::Clearance | Kind::Short)), "{drc:?}");

    // Case 2: a multi-layer fixed prefix on back copper touches the front classed pad only through
    // a joined fixed via at `mid`, transitioning back to front copper via a fixed via at `head`.
    let (s_via, _, _) = classed_neck_down_board(150_000, 15_000, 220_000, 15_000, None);
    let via_layers = copper_layers(&s_via);
    let (via_front, via_back) = (via_layers[0], via_layers[1]);
    let mut via_req = request(&s_via, head, to);
    via_req.width_nm = 300_000;
    via_req.layer = via_front;
    via_req.origin = Some((origin, via_back));
    via_req.fixed = vec![
        FixedCopper::Segment { start: origin, end: mid, layer: via_back, width_nm: 300_000 },
        FixedCopper::Segment { start: mid, end: head, layer: via_back, width_nm: 300_000 },
        FixedCopper::Via { at: mid, diameter_nm: 600_000 },
        FixedCopper::Via { at: head, diameter_nm: 600_000 },
    ];
    let via_plan = s_via.plan_route(&query(&s_via), &via_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(via_plan.outcome, Outcome::Reached, "{via_plan:?}");
    assert_eq!(via_plan.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));

    // Case 2b: the same multi-layer prefix with a single unsplit back-layer segment passing over
    // the fixed via at `mid` (and also with an off-centerline fixed via tangent to the segment)
    // must still include that via in the class-minimum lookup; a disjoint via must not.
    for via_at in [mid, p(450_000, -3_000_000)] {
        via_req.fixed = vec![
            FixedCopper::Segment { start: origin, end: head, layer: via_back, width_nm: 300_000 },
            FixedCopper::Via { at: via_at, diameter_nm: 600_000 },
            FixedCopper::Via { at: head, diameter_nm: 600_000 },
        ];
        let unsplit_plan = s_via.plan_route(&query(&s_via), &via_req, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(unsplit_plan.outcome, Outcome::Reached, "{unsplit_plan:?}");
        assert_eq!(unsplit_plan.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));
    }
    via_req.fixed = vec![
        FixedCopper::Segment { start: origin, end: head, layer: via_back, width_nm: 300_000 },
        FixedCopper::Via { at: p(0, 3_000_000), diameter_nm: 600_000 },
        FixedCopper::Via { at: head, diameter_nm: 600_000 },
    ];
    let disjoint_plan = s_via.plan_route(&query(&s_via), &via_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(disjoint_plan.outcome, Outcome::Reached, "{disjoint_plan:?}");
    assert_eq!(disjoint_plan.narrowed, Some(NarrowedLeg { index: 1, width_nm: 150_000 }));

    // Case 3: pickup on one net while the fixed-prefix interior crosses a different net must
    // reject neck-down rather than sizing to board minimum.
    let (s_conflict, _, _) = classed_neck_down_board(150_000, 15_000, 220_000, 15_000, Some(15_000));
    let conflict_layer = copper_layers(&s_conflict)[0];
    let other_net_pad = p(2_550_000, 0);
    let mut conflict_req = request(&s_conflict, head, to);
    conflict_req.width_nm = 300_000;
    conflict_req.origin = Some((other_net_pad, conflict_layer));
    conflict_req.fixed = vec![
        FixedCopper::Segment { start: other_net_pad, end: origin, layer: conflict_layer, width_nm: 300_000 },
        FixedCopper::Segment { start: origin, end: head, layer: conflict_layer, width_nm: 300_000 },
    ];
    let conflict_plan = s_conflict.plan_route(&query(&s_conflict), &conflict_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert!(conflict_plan.narrowed.is_none(), "{conflict_plan:?}");

    // Case 4: starting-contact clearance exemptions stay separate from the fixed-prefix net union.
    // Both gap pads share the classed net touched by the fixed-prefix interior, while pickup is in
    // free space. At 25_000 nm clearance, a 220_000 nm leg leaves only 15_000 nm to each pad and
    // must be rejected (no same-net exemption); at 15_000 nm clearance it fits and narrows to 220_000.
    for (clearance_nm, expect_narrowed) in [(25_000, false), (15_000, true)] {
        let mut s_same = Session::default();
        s_same.apply("project.new", &json!({"create_board":true})).unwrap();
        let mut symbols = Vec::new();
        for (i, (x, y)) in [(-1_575_000, 0), (1_575_000, 0), (-975_000, -3_000_000)].into_iter().enumerate() {
            add(&mut s_same, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":(i as i64) * 10_160_000}));
            let symbol = s_same.project().unwrap().symbols().last().unwrap().id();
            add(
                &mut s_same,
                crate::PLACE_FOOTPRINT,
                json!({"symbol":symbol,"definition":"resistor-0805","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":y}),
            );
            symbols.push(symbol);
        }
        add(&mut s_same, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[2],"terminal":"2"}}));
        add(&mut s_same, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[1],"terminal":"1"},"to":{"symbol":symbols[2],"terminal":"2"}}));
        add(&mut s_same, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
        add(&mut s_same, crate::board::update::INITIALIZE_BASELINE, json!({}));
        let board = view(&s_same).target.board;
        add(
            &mut s_same,
            crate::SET_RULES,
            json!({"board":board,"rules":crate::board::rules::Values {
                clearance_nm, min_track_width_nm: 150_000, preferred_track_width_nm: 300_000, ..Default::default()
            }}),
        );
        let fp = view(&s_same).footprints().find(|fp| fp.pads.iter().any(|pad| pad.number == "2" && pad.center == mid)).unwrap().id;
        let target_net = view(&s_same).net_class_target_for_copper(&format!("{fp}:2")).unwrap().unwrap();
        add(
            &mut s_same,
            crate::net_classes::CREATE,
            json!({"name":"Route class","rules":{"clearance_nm":clearance_nm,"min_track_width_nm":220_000,"preferred_track_width_nm":300_000}}),
        );
        let class_id = s_same.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Route class").unwrap().id;
        add(&mut s_same, crate::nets::SET_CLASSES, json!({"target":target_net,"classes":[class_id]}));
        let same_layer = copper_layers(&s_same)[0];
        let mut same_req = request(&s_same, head, to);
        same_req.width_nm = 300_000;
        same_req.origin = Some((origin, same_layer));
        same_req.fixed = vec![FixedCopper::Segment { start: origin, end: head, layer: same_layer, width_nm: 300_000 }];
        let same_plan = s_same.plan_route(&query(&s_same), &same_req, DEFAULT_BUDGET, &|| false).unwrap();
        if expect_narrowed {
            assert_eq!(same_plan.outcome, Outcome::Reached, "{same_plan:?}");
            assert_eq!(same_plan.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));
        } else {
            assert!(same_plan.narrowed.is_none(), "{same_plan:?}");
        }
    }

    // Case 5: when both board and class minimums are below MIN_WIDTH_NM, neck-down floors the
    // middle leg at MIN_WIDTH_NM rather than zero.
    let s_floor = neck_down_board(0, 100_000);
    let mut floor_req = request(&s_floor, p(0, -3_000_000), p(0, 3_000_000));
    floor_req.width_nm = 300_000;
    let floor_plan = s_floor.plan_route(&query(&s_floor), &floor_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(floor_plan.outcome, Outcome::Reached, "{floor_plan:?}");
    assert_eq!(floor_plan.narrowed, Some(NarrowedLeg { index: 1, width_nm: crate::board::track::MIN_WIDTH_NM }));

    // Case 6: when a connected net class specifies a minimum below the board minimum, the
    // resulting minimum width stays at the board minimum and rejects any narrower fixed prefix.
    let (s_board_min, _, _) = classed_neck_down_board(220_000, 15_000, 150_000, 15_000, None);
    let board_min_layer = copper_layers(&s_board_min)[0];
    let mut board_min_req = request(&s_board_min, head, to);
    board_min_req.width_nm = 300_000;
    board_min_req.origin = Some((origin, board_min_layer));
    board_min_req.fixed = vec![FixedCopper::Segment { start: origin, end: head, layer: board_min_layer, width_nm: 200_000 }];
    let rejected = s_board_min.plan_route(&query(&s_board_min), &board_min_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert!(rejected.narrowed.is_none(), "{rejected:?}");
    assert_ne!(rejected.outcome, Outcome::Reached, "{rejected:?}");
    board_min_req.fixed = vec![FixedCopper::Segment { start: origin, end: head, layer: board_min_layer, width_nm: 220_000 }];
    let accepted = s_board_min.plan_route(&query(&s_board_min), &board_min_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(accepted.outcome, Outcome::Reached, "{accepted:?}");
    assert_eq!(accepted.narrowed, Some(NarrowedLeg { index: 1, width_nm: 220_000 }));
}

/// A command-created 0805 pair and connected rails matching the pad-gap walkaround report.
fn pad_gap_board() -> Session {
    pad_gap_board_with_pickup(false)
}

/// Include an optional isolated starting pad before accepting the board/package baseline.
fn pad_gap_board_with_pickup(extra_pickup: bool) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for x in [0, 20_000_000] {
        add(&mut s, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        add(&mut s, crate::PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0805","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":0}));
        symbols.push(symbol);
    }
    add(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    if extra_pickup {
        add(&mut s, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":30_000_000,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        add(
            &mut s,
            crate::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":2_811_000,"y_nm":6_350_000}),
        );
    }
    add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    add(&mut s, crate::board::update::INITIALIZE_BASELINE, json!({}));
    let layer = copper_layers(&s)[0];
    for (points, width) in [
        (vec![p(-975_000, 0), p(-975_000, 5_000_000), p(19_025_000, 5_000_000), p(19_025_000, 0)], 500_000),
        (vec![p(0, 5_800_000), p(20_000_000, 5_800_000)], 250_000),
        (vec![p(17_000_000, 5_000_000), p(17_000_000, 8_000_000)], 250_000),
    ] {
        add(&mut s, ADD_TRACKS, json!({"layer":layer,"points":points,"width_nm":width}));
    }
    s
}

/// A legal cursor in the gap must be reached on both axes, without adopting either pad's net.
#[test]
fn walkaround_reaches_legal_cursor_positions_in_a_concave_pad_gap() {
    let s = pad_gap_board();
    let head = p(2_286_000, 6_350_000);
    for x in [-127_000, 0, 127_000] {
        for y in [-508_000, -254_000, 0, 254_000, 508_000] {
            let target = p(x, y);
            let req = request(&s, head, target);
            let mut witness = Session::default();
            witness.open_snapshot(s.snapshot().unwrap());
            witness.apply(ADD_TRACKS,&json!({"board":view(&witness).target.board,"layer":req.layer,"width_nm":WIDTH,"points":[head,p(-1_800_000,head.y_nm),p(-1_800_000,-1_200_000),p(x,-1_200_000),target],"replacements":[],"expected_revision":witness.revision()})).unwrap();
            let result = plan(&s, &req);
            assert_eq!(result.outcome, Outcome::Reached, "legal target {target:?}: {result:?}");
            assert_eq!(result.points.last(), Some(&target));
            let mut candidate = Session::default();
            candidate.open_snapshot(s.snapshot().unwrap());
            commit_and_agree(&mut candidate, &result, req.layer, WIDTH);
        }
    }
}

/// A target-side retry keeps the original unconnected pad as its contact authority;
/// it cannot adopt the nearby named copper or lose the starting pad's own-island exemption.
#[test]
fn walkaround_retry_keeps_the_original_unconnected_pickup() {
    let mut s = pad_gap_board_with_pickup(true);
    let head = p(2_286_000, 6_350_000);
    let captured = query(&s);
    assert!(captured.objects().iter().any(|o| o.at == head && o.intended_nets.is_empty()));
    let req = request(&s, head, p(0, -254_000));
    let result = plan(&s, &req);
    assert_eq!(result.outcome, Outcome::Reached, "{result:?}");
    assert_eq!(result.points.first(), Some(&head));
    assert_eq!(result.points.last(), Some(&req.target));
    commit_and_agree(&mut s, &result, req.layer, WIDTH);
    for x in [-254_000, 254_000] {
        let mut candidate = Session::default();
        candidate.open_snapshot(pad_gap_board().snapshot().unwrap());
        let blocked = plan(&candidate, &request(&candidate, p(2_286_000, 6_350_000), p(x, -254_000)));
        assert!(!matches!(blocked.outcome, Outcome::Reached), "a blocked pad-clearance target was reached");
    }
}

/// A blocked cursor beside a trace should approach its nearby clearance boundary instead
/// of leaving the preview at an obstacle encountered much earlier along the route.
#[test]
fn blocked_cursor_approach_tracks_the_clearance_boundary() {
    let s = pad_gap_board();
    let head = p(6_096_000, 6_858_000);
    for y in [1_016_000, 2_032_000, 3_048_000, 4_064_000] {
        let target = p(-1_524_000, y);
        let req = request(&s, head, target);
        let boundary = p(-1_550_002, y);
        let mut witness = Session::default();
        witness.open_snapshot(s.snapshot().unwrap());
        witness
            .apply(
                ADD_TRACKS,
                &json!({"board":view(&witness).target.board,"layer":req.layer,"width_nm":WIDTH,
            "points":[head,p(-1_600_000,head.y_nm),p(-1_600_000,y),boundary],"replacements":[],"expected_revision":witness.revision()}),
            )
            .unwrap();
        let polls = std::cell::Cell::new(0);
        let planned = s
            .plan_route(&query(&s), &req, DEFAULT_BUDGET, &|| {
                polls.set(polls.get() + 1);
                false
            })
            .unwrap();
        let Outcome::Blocked { last_legal } = planned.outcome else { panic!("{planned:?}") };
        assert_eq!(planned.adjusted_target, Some(last_legal));
        assert_eq!(planned.points.last(), Some(&last_legal));
        assert!(
            (last_legal.x_nm - target.x_nm).abs() <= 50_000 && (last_legal.y_nm - y).abs() <= 2,
            "blocked cursor{target:?} should remain close to clearance, got{planned:?}"
        );
        let mut candidate = Session::default();
        candidate.open_snapshot(s.snapshot().unwrap());
        commit_and_agree(&mut candidate, &planned, req.layer, WIDTH);
        if y == 4_064_000 {
            let before = encode_documents(s.snapshot().unwrap()).unwrap();
            let mut command_session = Session::default();
            command_session.open_snapshot(s.snapshot().unwrap());
            let response = command_session
                .execute(PLAN_ROUTE, &json!({"board":view(&s).target.board,"from":head,"to":target,"layer":req.layer,"width_nm":WIDTH}))
                .unwrap();
            assert_eq!(response["route_plan"]["adjusted_target"], json!(last_legal));
            assert_eq!(response["route_plan"]["outcome"]["kind"], "blocked");
            let context = s.route_planning(view(&s).target).unwrap();
            let mut job = s.prepare_route_plan(&context, req.clone(), DEFAULT_BUDGET).unwrap();
            let mut done = false;
            for _ in 0..100_000 {
                let probes = job.progress().completed;
                if job.step(1) {
                    done = true;
                    break;
                }
                assert!(job.progress().completed <= probes + 1);
            }
            assert!(done);
            assert_eq!(job.take_result().unwrap().unwrap(), planned);
            let count = std::cell::Cell::new(0);
            let canceled = s
                .plan_route(&query(&s), &req, DEFAULT_BUDGET, &|| {
                    count.set(count.get() + 1);
                    count.get() >= polls.get() - 1
                })
                .unwrap();
            assert_eq!(canceled.outcome, Outcome::Canceled);
            assert_eq!(canceled.points, vec![head]);
            assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        }
    }
}

/// A single round obstacle isolates optional cursor refinement from the primary walk.
#[test]
fn refinement_exhaustion_keeps_a_certified_prefix() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    add(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    add(&mut session, ADD_VIA, json!({"at":p(5_000_000,0),"via_diameter_nm":1_000_000,"via_drill_nm":300_000}));
    let request = request(&session, p(0, 0), p(5_000_000, 200_000));
    let query = query(&session);
    let refined = session.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap();
    let prefix = session.plan_route(&query, &request, 45, &|| false).unwrap();
    let Outcome::Blocked { last_legal } = prefix.outcome else { panic!("{prefix:?}") };
    assert_eq!(prefix.probes, 45);
    assert_eq!(prefix.points, [request.head, last_legal]);
    assert_ne!(last_legal, request.head);
    assert_eq!(prefix.adjusted_target, Some(last_legal));
    assert_ne!(prefix.adjusted_target, refined.adjusted_target);
    let no_prefix = session.plan_route(&query, &request, 1, &|| false).unwrap();
    assert_eq!(no_prefix.outcome, Outcome::Incomplete);
    assert_eq!(no_prefix.points, [request.head]);
    assert!(no_prefix.adjusted_target.is_none());
    commit_and_agree(&mut session, &prefix, request.layer, WIDTH);
}

/// Both pointer-only movement and continuation from a fixed top bend reach legal pad-gap
/// targets and certify the visible clearance endpoint at an obstructed inside corner.
#[test]
fn pad_bend_continuations_keep_a_placeable_clearance_endpoint() {
    let s = pad_gap_board();
    let origin = p(-1_016_000, 6_096_000);
    let above = plan(&s, &request(&s, origin, p(-660_000, -900_000)));
    assert_eq!(above.adjusted_target, Some(p(-660_000, -1_050_002)));
    for fixed in [false, true] {
        let head = if fixed { *above.points.last().unwrap() } else { origin };
        let mut previous = if fixed { Vec::new() } else { above.points.clone() };
        for (target, expected) in [
            (p(-254_000, 1_016_000), None),
            (p(-508_000, 5_334_000), Some(p(-399_998, 4_424_998))),
            (p(-254_000, 4_572_000), Some(p(-254_000, 4_424_998))),
            (p(-300_000, 4_300_000), None),
        ] {
            let mut req = request(&s, head, target);
            req.origin = Some((origin, req.layer));
            req.previous = previous;
            let mut result = plan(&s, &req);
            assert_eq!(result.adjusted_target, expected, "fixed{fixed} cursor{target:?}: {result:?}");
            assert_eq!(result.outcome, expected.map_or(Outcome::Reached, |last_legal| Outcome::Blocked { last_legal }));
            assert_eq!(result.points.last(), Some(&expected.unwrap_or(target)));
            previous = result.points.clone();
            if fixed {
                let mut complete = above.points.clone();
                complete.extend(result.points.into_iter().skip(1));
                result.points = complete;
            }
            let mut candidate = Session::default();
            candidate.open_snapshot(s.snapshot().unwrap());
            let original = encode_documents(candidate.snapshot().unwrap()).unwrap();
            candidate
                .apply(
                    ADD_TRACKS,
                    &json!({"board":view(&s).target.board,"layer":req.layer,"width_nm":WIDTH,
                "points":result.points,"replacements":[],"expected_revision":candidate.revision()}),
                )
                .unwrap();
            candidate.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(original, encode_documents(candidate.snapshot().unwrap()).unwrap());
            commit_and_agree(&mut candidate, &result, req.layer, WIDTH);
        }
    }
}

/// Sub-grid cursor movement beside a pad/trace junction must not collapse a route.
/// Independent strict-command witnesses establish that each tested legal target is reachable,
/// including a target exactly at the trace's clearance boundary.
#[test]
fn pad_pocket_subgrid_targets_agree_with_legal_command_witnesses() {
    let s = pad_gap_board();
    let q = query(&s);
    for head in [p(-1_016_000, 6_096_000), p(-1_070_000, 6_125_000), p(-1_143_000, 6_223_000)] {
        for x in [-400_000, -300_000, -254_000, -200_000, 0] {
            for y in [762_000, 1_016_000, 1_100_000, 1_270_000] {
                let target = p(x, y);
                let req = request(&s, head, target);
                let probe = q.probe_membership(&Contour::capsule(target, target, WIDTH as f64 / 2.), &[req.layer], &[], None).unwrap();
                let legal = probe.decisions.iter().all(|d| !d.conflicting_nets && d.gap_nm >= d.clearance_nm as f64);
                let result = plan(&s, &req);
                assert!(result.probes <= DEFAULT_BUDGET);
                if !legal {
                    assert_ne!(result.outcome, Outcome::Reached, "{result:?}");
                    continue;
                }
                let mut witness = Session::default();
                witness.open_snapshot(s.snapshot().unwrap());
                let mut points = vec![head, p(-2_000_000, head.y_nm), p(-2_000_000, -2_000_000), p(0, -2_000_000), p(0, y), target];
                points.dedup();
                witness
                    .apply(
                        ADD_TRACKS,
                        &json!({"board":view(&s).target.board,"layer":req.layer,"width_nm":WIDTH,
                    "points":points,"replacements":[],"expected_revision":witness.revision()}),
                    )
                    .unwrap();
                assert_eq!(result.outcome, Outcome::Reached, "head{head:?} target{target:?}: {result:?}");
                assert_eq!(result.points.last(), Some(&target));
                let mut candidate = Session::default();
                candidate.open_snapshot(s.snapshot().unwrap());
                candidate
                    .apply(
                        ADD_TRACKS,
                        &json!({"board":view(&s).target.board,"layer":req.layer,"width_nm":WIDTH,
                    "points":result.points,"replacements":[],"expected_revision":candidate.revision()}),
                    )
                    .unwrap();
                candidate.apply("edit.undo", &json!({})).unwrap();
                commit_and_agree(&mut candidate, &result, req.layer, WIDTH);
            }
        }
    }
}

/// Fixed vias can precede a segment in the MCP payload without moving the
/// original pickup from front copper to the new route layer.
#[test]
fn shove_pickup_uses_first_fixed_segment_after_a_via() {
    let mut s = board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let start = p(1_000_000, 0);
    let head = p(5_000_000, 0);
    let target = p(8_000_000, 0);
    add(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH,"points":[p(0,0),start]}));
    let track = view(&s).tracks()[0].id;
    let board = view(&s).target.board;
    add(&mut s, SET_COPPER_LOCKED, json!({"board":board,"tracks":[track],"locked":true}));
    let segment = FixedCopper::Segment { start, end: head, layer: front, width_nm: WIDTH };
    let via = FixedCopper::Via { at: head, diameter_nm: 600_000 };
    let plan = |fixed| s.route_plan_query(&json!({"mode":"shove","from":head,"to":target,"layer":back,"width_nm":WIDTH,"fixed":fixed})).unwrap();
    let result = plan([via.clone(), segment.clone()]);
    assert_eq!(result, plan([segment, via]));
    assert_eq!(result["route_plan"]["outcome"]["kind"], "reached");
}

/// A pickup refused by the board edge names nothing, even when a later preview leg hits copper.
/// The head decides the refusal; the preview legs must not lend it their own blocker.
#[test]
fn edge_refused_pickup_does_not_blame_a_preview_leg() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    add(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":[p(20_000_000, 15_000_000), p(20_000_000, 25_000_000)]}));
    let mut request = request(&s, p(24_900_000, 20_000_000), p(15_000_000, 20_000_000));
    request.mode = Mode::Highlight;
    let plan = plan(&s, &request);
    assert!(plan.start_blocked, "the head is inside the edge clearance: {plan:?}");
    assert!(plan.start_blocker.is_none(), "the board edge has no query address: {plan:?}");
    assert!(plan.blocker.is_some(), "the preview leg still reports its own blocker: {plan:?}");
}

/// A pickup refused by a named pad carries that pad, so the refusal can name it.
#[test]
fn named_head_blocker_is_reported_for_the_refusal() {
    let s = board();
    let footprint = view(&s).footprints().next().unwrap();
    let (id, head) = (footprint.id.clone(), footprint.position);
    let mut request = request(&s, head, p(head.x_nm, head.y_nm - 5_000_000));
    for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
        request.mode = mode;
        let plan = plan(&s, &request);
        assert!(plan.start_blocked, "{mode:?}: both pads sit inside the pickup clearance: {plan:?}");
        let blocker = plan.start_blocker.as_deref().unwrap_or_default();
        assert!(blocker.starts_with(&id), "{mode:?}: the refusal names a pad of the footprint: {plan:?}");
    }
}

/// A gesture via dropped within clearance of front copper of another net is refused the same
/// way in every mode, naming that copper as the start blocker, even when the route continues
/// on the back; the same via at a legal distance lets every mode reach (#1927).
#[test]
fn a_fixed_via_too_close_to_front_copper_blocks_every_mode_alike() {
    let s = board();
    let layers = copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let q = query(&s);
    let pad_contour = q.objects().iter().find(|o| o.name == "footprint-6:1").unwrap().contour.clone();
    let centre = pad(&s, "footprint-6", "1");
    const VIA: i64 = 600_000;
    // Slide a via out to the left of the pad until its copper is `gap` away from the pad's.
    let via_at = |gap: f64| {
        let mut x = centre.x_nm;
        loop {
            x -= 1_000;
            let at = p(x, centre.y_nm);
            if Contour::capsule(at, at, VIA as f64 / 2.).gap(&pad_contour) >= gap {
                return at;
            }
        }
    };
    let modes = [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias];
    for (gap, legal) in [(100_000., false), (300_000., true)] {
        let at = via_at(gap);
        let start = p(at.x_nm - 3_000_000, at.y_nm);
        for mode in modes {
            let mut req = request(&s, at, p(at.x_nm, at.y_nm - 3_000_000));
            req.mode = mode;
            req.layer = back;
            req.origin = Some((start, front));
            req.fixed = vec![FixedCopper::Segment { start, end: at, layer: front, width_nm: WIDTH }, FixedCopper::Via { at, diameter_nm: VIA }];
            let budget = mode.default_probe_budget();
            let result = s.plan_route(&q, &req, budget, &|| false).unwrap();
            if legal {
                assert!(!result.start_blocked, "{mode:?} at {gap}: {result:?}");
            } else {
                assert!(result.start_blocked, "{mode:?} at {gap}: {result:?}");
                assert_eq!(result.start_blocker.as_deref(), Some("footprint-6:1"), "{mode:?}");
                assert_eq!(result.points, vec![at], "{mode:?}");
            }
        }
    }
}

/// A gesture via touching a net-tie bridge it does not belong to is refused in every mode, as a
/// leg touching it would be; the same via clear of the bridge lets every mode go on (#1927).
#[test]
fn a_fixed_via_touching_a_net_tie_bridge_blocks_every_mode() {
    let mut s = crate::board::track::preparation::tests::tie_bridge_fixture();
    outline(&mut s);
    let layers = copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let q = query(&s);
    let at = view(&s).footprints().next().unwrap().position;
    const VIA: i64 = 400_000;
    let start = p(at.x_nm, at.y_nm + 1_000_000);
    // The bridge spans ±0.1 mm about the footprint: 0.25 mm up the via overlaps it, 0.5 mm clears it.
    for (rise, legal) in [(250_000, false), (500_000, true)] {
        let via = p(at.x_nm, at.y_nm + rise);
        for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
            let mut req = request(&s, via, start);
            req.mode = mode;
            req.layer = back;
            req.origin = Some((start, front));
            req.fixed = vec![FixedCopper::Segment { start, end: via, layer: front, width_nm: WIDTH }, FixedCopper::Via { at: via, diameter_nm: VIA }];
            let result = s.plan_route(&q, &req, mode.default_probe_budget(), &|| false).unwrap();
            assert_eq!(result.start_blocked, !legal, "{mode:?} at {rise}: {result:?}");
            if legal {
                assert_eq!(result.outcome, Outcome::Reached, "{mode:?} at {rise}: {result:?}");
            } else {
                assert_eq!(result.points, vec![via], "{mode:?}");
            }
        }
    }
}

/// A gesture via near another segment of the pickup's own no-net island is legal in every mode,
/// as it is for ordinary legs; the same gap to a separate no-net track still blocks (#1927). The
/// walking modes refuse that via up front; the shove modes leave the unlocked track to the
/// solver, which cannot push it clear past the pickup's track and names one of them.
#[test]
fn a_fixed_via_near_its_own_no_net_island_is_legal_in_every_mode() {
    for joined in [true, false] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        add(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        outline_square(&mut s, 0, 0, 10);
        let layers = copper_layers(&s);
        let (front, back) = (layers[0], layers[1]);
        let (a, b, c, d) = (p(5_000_000, 5_000_000), p(7_000_000, 5_000_000), p(7_000_000, 5_600_000), p(5_000_000, 5_600_000));
        if joined {
            add(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH,"points":[a, b, c, d]}));
        } else {
            add(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH,"points":[a, b]}));
            add(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH,"points":[c, d]}));
        }
        let q = query(&s);
        // The upper segment's copper is 0.175 mm from the via's, inside the clearance rule.
        let upper_id = view(&s).tracks().iter().find(|t| t.start == d || t.end == d).unwrap().id.to_string();
        let upper = q.objects().iter().find(|o| o.name == upper_id).unwrap().contour.clone();
        assert!((174_000. ..176_000.).contains(&Contour::capsule(a, a, 300_000.).gap(&upper)));
        for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
            let mut req = request(&s, a, p(5_000_000, 2_000_000));
            req.mode = mode;
            req.layer = back;
            req.origin = Some((a, front));
            req.fixed = vec![FixedCopper::Via { at: a, diameter_nm: 600_000 }];
            let result = s.plan_route(&q, &req, mode.default_probe_budget(), &|| false).unwrap();
            let shoves = matches!(mode, Mode::Shove | Mode::ShoveVias);
            assert_eq!(result.start_blocked, !joined && !shoves, "{mode:?} joined {joined}: {result:?}");
            if joined {
                assert_eq!(result.outcome, Outcome::Reached, "{mode:?}: {result:?}");
            } else {
                assert_eq!(result.points, vec![a], "{mode:?}: {result:?}");
                if shoves {
                    let tracks: Vec<String> = view(&s).tracks().iter().map(|track| track.id.to_string()).collect();
                    assert!(result.blocker.as_ref().is_some_and(|blocker| tracks.contains(blocker)), "{mode:?}: {result:?}");
                }
            }
        }
    }
}

/// A gesture via touching its own pad and an unlocked track of another net leaves the track to
/// the shove modes: the track adds no net to the via, so the pad is not taken for a short and
/// the via is not refused up front, while Walkaround refuses it (#1927).
#[test]
fn a_movable_foreign_track_does_not_make_the_via_pad_a_short() {
    let mut s = board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (own, other) = (pad(&s, "footprint-8", "2"), pad(&s, "footprint-8", "1"));
    let q = query(&s);
    let contour = |name: &str| q.objects().iter().find(|o| o.name == name).unwrap().contour.clone();
    let (own_pad, other_pad) = (contour("footprint-8:2"), contour("footprint-8:1"));
    let clearance = q.authority().rules().values.clearance_nm as f64;
    // A net-1 track from the other pad runs above the own pad at the rule's clearance plus 0.05 mm.
    let mut y = own.y_nm;
    while Contour::capsule(p(other.x_nm, y), p(own.x_nm + 2_000_000, y), WIDTH as f64 / 2.).gap(&own_pad) < clearance + 50_000. {
        y += 10_000;
    }
    add(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH,"points":[other, p(other.x_nm, y), p(own.x_nm + 2_000_000, y)]}));
    let q = query(&s);
    let track = Contour::capsule(p(other.x_nm, y), p(own.x_nm + 2_000_000, y), WIDTH as f64 / 2.);
    // A via right of the own pad's centre that reaches both the pad and the track.
    let at = p(own.x_nm + 300_000, (own.y_nm + y) / 2);
    let radius = (y - own.y_nm) as f64 / 2. + 50_000.;
    let via = Contour::capsule(at, at, radius);
    assert!(via.gap(&own_pad) < 0. && via.gap(&track) < 0., "via must touch the pad and the track");
    assert!(via.gap(&other_pad) >= clearance, "via must clear the other pad");
    for mode in [Mode::Walkaround, Mode::Shove, Mode::ShoveVias] {
        let mut req = request(&s, at, p(at.x_nm, at.y_nm - 3_000_000));
        req.mode = mode;
        req.layer = back;
        req.origin = Some((own, front));
        req.fixed = vec![
            FixedCopper::Segment { start: own, end: at, layer: front, width_nm: WIDTH },
            FixedCopper::Via { at, diameter_nm: 2 * radius as i64 },
        ];
        let result = s.plan_route(&q, &req, mode.default_probe_budget(), &|| false).unwrap();
        // Walkaround cannot move the track, so the via joining two nets is refused up front.
        assert_eq!(result.start_blocked, mode == Mode::Walkaround, "{mode:?}: {result:?}");
    }
}

/// A gesture that starts in free space joins a net through one of its pieces; a via of the same
/// connected gesture may then sit within clearance of copper on that net without touching it,
/// in every mode and whichever piece joins the net first. A piece that shares no end with the
/// via's part of the gesture lends it no net, so the via stays refused (#1927).
#[test]
fn a_gesture_via_takes_the_nets_of_its_connected_gesture() {
    let s = board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let q = query(&s);
    // Both pads are on net 0; the near via sits 0.1 mm right of the second, inside clearance.
    let (pad_at, second) = (pad(&s, "footprint-8", "2"), pad(&s, "footprint-11", "2"));
    let second_pad = q.objects().iter().find(|o| o.name == "footprint-11:2").unwrap().contour.clone();
    const VIA: i64 = 600_000;
    let mut x = second.x_nm;
    let near = loop {
        x += 1_000;
        let at = p(x, second.y_nm);
        if Contour::capsule(at, at, VIA as f64 / 2.).gap(&second_pad) >= 100_000. {
            break at;
        }
    };
    let short = p(pad_at.x_nm, pad_at.y_nm - 1_000_000);
    let segment = |start, end, layer| FixedCopper::Segment { start, end, layer, width_nm: WIDTH };
    let via = |at| FixedCopper::Via { at, diameter_nm: VIA };
    // (case, fixed pieces, head, legal): the head is the last piece's end.
    let below = |at: Point| p(at.x_nm, at.y_nm - 2_000_000);
    let cases = [
        ("joined first", vec![segment(below(pad_at), pad_at, front), via(pad_at), segment(pad_at, near, back), via(near)], near, true),
        ("stops short", vec![segment(below(short), short, front), via(short), segment(short, near, back), via(near)], near, false),
        ("joined last", vec![segment(below(near), near, front), via(near), segment(near, pad_at, back), via(pad_at)], pad_at, true),
        ("joined last short", vec![segment(below(near), near, front), via(near), segment(near, short, back), via(short)], short, false),
        ("no via between", vec![segment(below(pad_at), pad_at, front), segment(pad_at, near, back), via(near)], near, false),
    ];
    for (case, fixed, head, legal) in cases {
        let start = match fixed[0] {
            FixedCopper::Segment { start, .. } => start,
            FixedCopper::Via { at, .. } => at,
        };
        for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
            let mut req = request(&s, head, p(head.x_nm, head.y_nm - 3_000_000));
            req.mode = mode;
            req.layer = back;
            req.origin = Some((start, front));
            req.fixed = fixed.clone();
            let result = s.plan_route(&q, &req, mode.default_probe_budget(), &|| false).unwrap();
            assert_eq!(result.start_blocked, !legal, "{case} {mode:?}: {result:?}");
            if !legal {
                assert_eq!(result.start_blocker.as_deref(), Some("footprint-11:2"), "{case} {mode:?}");
            }
        }
    }
}

/// A gesture via dropped on a net-tie member pad may overlap the tie's bridge: the pad it starts
/// from proves the via's net is a member, as candidate validation accepts, so the walking modes
/// reach (including when carrying an unrelated prior displacement) while a via touching only the
/// bridge or a displaced track stays refused (#1927). The shove planner checks the via against the
/// bridge again on its own and still refuses it, as before this check existed.
#[test]
fn a_fixed_via_on_a_net_tie_member_pad_may_touch_its_bridge_when_walking() {
    let mut s = crate::board::track::preparation::tests::tie_bridge_fixture();
    outline(&mut s);
    let layers = copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let at = view(&s).footprints().next().unwrap().position;
    let lead = view(&s).footprints().next().unwrap().pads.iter().find(|pad| pad.net_membership.is_some()).unwrap().center;
    // Add an unrelated track far from the net tie so we can test projected prior displacements.
    add(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [p(0, 20_000_000), p(10_000_000, 20_000_000)]}));
    let unrelated = view(&s).tracks().iter().find(|t| t.start == p(0, 20_000_000)).unwrap().id;
    let unrelated_repl =
        crate::board::track::replacements::Replacement { track: unrelated, points: vec![p(0, 21_000_000), p(10_000_000, 21_000_000)] };
    let q = query(&s);
    const VIA: i64 = 400_000;
    // The member pad sits 1 mm from the footprint and its bridge spans ±0.9 mm, so the via overlaps
    // it. The fixture's definition is placed more than once, so look for this footprint's bridge.
    let via = Contour::capsule(lead, lead, VIA as f64 / 2.);
    assert!((0..q.objects().len()).any(|index| q.is_tie_bridge(index) && via.gap(&q.objects()[index].contour) < 0.));
    let target = p(lead.x_nm, lead.y_nm + 3_000_000);
    for replacements in [Vec::new(), vec![unrelated_repl.clone()]] {
        for mode in [Mode::Walkaround, Mode::Highlight] {
            let mut req = request(&s, lead, target);
            req.mode = mode;
            req.layer = back;
            req.origin = Some((lead, front));
            req.fixed = vec![FixedCopper::Via { at: lead, diameter_nm: VIA }];
            req.replacements = replacements.clone();
            let result = s.plan_route(&q, &req, mode.default_probe_budget(), &|| false).unwrap();
            assert!(!result.start_blocked, "{mode:?} repls={}: {result:?}", replacements.len());
            assert_eq!(result.outcome, Outcome::Reached, "{mode:?} repls={}: {result:?}", replacements.len());
            assert_eq!(result.replacements, replacements, "{mode:?}");
        }
    }
    // Add a feeder track on the member net, then displace it onto the bridge away from the pad:
    // displaced copper must NOT authenticate a fixed via touching only the bridge and that track.
    let feeder_end = p(lead.x_nm, lead.y_nm + 2_000_000);
    add(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [lead, feeder_end]}));
    let feeder = view(&s).tracks().iter().find(|t| t.start == lead || t.end == lead).unwrap().id;
    let q = query(&s);
    let bridge_via = p(at.x_nm, at.y_nm + 250_000);
    let displaced_feeder =
        crate::board::track::replacements::Replacement { track: feeder, points: vec![bridge_via, p(at.x_nm, at.y_nm + 2_000_000)] };
    for mode in [Mode::Walkaround, Mode::Highlight] {
        let mut req = request(&s, bridge_via, p(at.x_nm, at.y_nm + 3_000_000));
        req.mode = mode;
        req.layer = back;
        req.origin = Some((bridge_via, front));
        req.fixed = vec![FixedCopper::Via { at: bridge_via, diameter_nm: VIA }];
        req.replacements = vec![displaced_feeder.clone()];
        let result = s.plan_route(&q, &req, mode.default_probe_budget(), &|| false).unwrap();
        assert!(result.start_blocked, "{mode:?} must reject bridge contact backed only by displaced copper: {result:?}");
    }
}

/// Touching unassigned pads join two raw islands. Replacing the only feeder invalidates
/// the other track's inherited net, so it can no longer authorize a fixed via at a bridge.
#[test]
fn a_fixed_via_on_a_net_tie_loses_proof_when_a_logical_feeder_moves() {
    const VIA: i64 = 400_000;
    let mut s2 = crate::board::track::preparation::tests::tie_bridge_fixture();
    outline(&mut s2);
    let mut project = s2.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let template = definition.pads[0].clone();
    let pad_a = crate::board::definition::RectPad {
        number: "3".into(),
        center: p(-400_000, 1_500_000),
        width_nm: 1_000_000,
        height_nm: 500_000,
        ..template.clone()
    };
    let pad_b =
        crate::board::definition::RectPad { number: "4".into(), center: p(400_000, 1_500_000), width_nm: 1_000_000, height_nm: 500_000, ..template };
    definition.pads.push(pad_a);
    definition.pads.push(pad_b);
    s2.open_snapshot(project);

    let layers2 = copper_layers(&s2);
    let (front2, back2) = (layers2[0], layers2[1]);
    let fp = view(&s2).footprints().next().unwrap();
    let at2 = fp.position;
    let lead2 = fp.pads.iter().find(|pad| pad.net_membership.is_some()).unwrap().center;
    let pad3 = fp.pads.iter().find(|pad| pad.number == "3").unwrap().center;
    let pad4 = fp.pads.iter().find(|pad| pad.number == "4").unwrap().center;
    let bridge_via2 = p(at2.x_nm, at2.y_nm + 250_000);

    // feeder connects member pad -> pad on same side (raw island 1); route_a connects the
    // touching unassigned pad on the opposite side -> bridge_via2 (raw island 2).
    let side = if lead2.x_nm >= at2.x_nm { 1 } else { -1 };
    let (pad_feeder, pad_route) = if (pad3.x_nm - at2.x_nm) * side > 0 { (pad3, pad4) } else { (pad4, pad3) };
    let feeder_tap = p(pad_feeder.x_nm + side * 300_000, pad_feeder.y_nm);
    let route_tap = p(pad_route.x_nm - side * 300_000, pad_route.y_nm);
    add(&mut s2, ADD_TRACKS, json!({"layer": front2, "width_nm": WIDTH, "points": [lead2, feeder_tap]}));
    add(&mut s2, ADD_TRACKS, json!({"layer": front2, "width_nm": WIDTH, "points": [route_tap, bridge_via2]}));
    let feeder2 = view(&s2).tracks().iter().find(|t| t.start == lead2 || t.end == lead2).unwrap().id;
    let route_a = view(&s2).tracks().iter().find(|t| t.start == route_tap || t.end == route_tap).unwrap().id;
    let q2 = query(&s2);
    let idx_f = q2.objects().iter().position(|o| o.name == feeder2.to_string()).unwrap();
    let idx_a = q2.objects().iter().position(|o| o.name == route_a.to_string()).unwrap();
    assert_ne!(q2.objects()[idx_f].island, q2.objects()[idx_a].island, "feeder and route_a must be on separate raw islands");
    assert!(q2.tie_logical_island(idx_f).is_some());
    assert_eq!(q2.tie_logical_island(idx_f), q2.tie_logical_island(idx_a), "touching unassigned pads must merge logical islands");
    let via = Contour::capsule(bridge_via2, bridge_via2, VIA as f64 / 2.);
    let hits = q2.probe(&via, &layers2, None).unwrap();
    let contacts: Vec<_> = hits.decisions.iter().filter(|d| d.touches).collect();
    assert_eq!(contacts.len(), 2);
    assert!(contacts.iter().any(|d| d.second == idx_a));
    assert!(contacts.iter().any(|d| q2.is_tie_bridge(d.second) && !d.clearance_violation));

    let severed = crate::board::track::replacements::Replacement {
        track: feeder2,
        points: vec![p(at2.x_nm - 5_000_000, at2.y_nm + 5_000_000), p(at2.x_nm - 3_000_000, at2.y_nm + 5_000_000)],
    };
    for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
        let mut req = request(&s2, bridge_via2, p(at2.x_nm, at2.y_nm + 3_000_000));
        req.mode = mode;
        req.layer = back2;
        req.origin = Some((bridge_via2, front2));
        req.fixed = vec![FixedCopper::Via { at: bridge_via2, diameter_nm: VIA }];
        if !mode.shoves() {
            let original = s2.plan_route(&q2, &req, mode.default_probe_budget(), &|| false).unwrap();
            assert_eq!(original.outcome, Outcome::Reached, "{mode:?} before moving the feeder: {original:?}");
        }
        req.replacements = vec![severed.clone()];
        let result = s2.plan_route(&q2, &req, mode.default_probe_budget(), &|| false).unwrap();
        assert!(result.start_blocked, "{mode:?} must reject bridge contact after severing sole feeder across logical component: {result:?}");
    }
}

/// A front-only (SMD) pad is no obstacle on back copper. A back probe over its centre meets
/// nothing of it while a front probe touches it, and a back route runs straight under it in every
/// mode, also when the route continues from a via it has just placed.
#[test]
fn a_front_smd_pad_does_not_block_a_back_route_under_it() {
    let s = board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (footprint, smd) = view(&s)
        .footprints()
        .flat_map(|f| {
            let id = f.id.clone();
            f.pads.into_iter().map(move |pad| (id.clone(), pad))
        })
        .find(
            |(_, pad)| matches!(&pad.copper_layers, Some(crate::board::view::CopperLayers::Resolved { layers, .. }) if layers.as_slice() == [front]),
        )
        .expect("the fixture has a front-only pad");
    let q = query(&s);
    let name = format!("{footprint}:{}", smd.number);
    let at = Contour::capsule(smd.center, smd.center, WIDTH as f64 / 2.);
    let back_hits = q.probe(&at, &[back], None).unwrap();
    assert!(back_hits.decisions.iter().all(|d| q.objects()[d.second].name != name), "{name} is an obstacle on back copper");
    let front_hits = q.probe(&at, &[front], None).unwrap();
    assert!(front_hits.decisions.iter().any(|d| q.objects()[d.second].name == name && d.touches), "{name} is on front copper");
    let (head, target) = (p(smd.center.x_nm - 1_000_000, smd.center.y_nm), p(smd.center.x_nm + 1_000_000, smd.center.y_nm));
    for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
        for fixed in [Vec::new(), vec![FixedCopper::Via { at: head, diameter_nm: 600_000 }]] {
            let vias = fixed.len();
            let request = Request { mode, fixed, layer: back, ..request(&s, head, target) };
            let plan = plan(&s, &request);
            assert_eq!(plan.outcome, Outcome::Reached, "{mode:?} with {vias} via(s): {plan:?}");
            assert_eq!(plan.points, [head, target], "{mode:?} with {vias} via(s) runs straight under {name}");
        }
    }
}

/// The interactive case after a via in Shove mode: a front stub leaves a front SMD pad, a via
/// changes to back copper, and the back section runs under the row of front SMD pads of other
/// nets. Nothing is on back copper, so every target gets the plain posture from the via, with
/// no displacement, exactly as in walkaround mode.
#[test]
fn a_back_section_after_a_via_ignores_front_smd_pads_when_shoving() {
    let s = board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let start = view(&s)
        .footprints()
        .flat_map(|f| f.pads)
        .filter(|pad| matches!(&pad.copper_layers, Some(crate::board::view::CopperLayers::Resolved { layers, .. }) if layers.as_slice() == [front]))
        .map(|pad| pad.center)
        .max_by_key(|center| center.x_nm)
        .expect("the fixture has front-only pads");
    let via = p(start.x_nm + 3_000_000, start.y_nm);
    let fixed = vec![FixedCopper::Segment { start, end: via, layer: front, width_nm: WIDTH }, FixedCopper::Via { at: via, diameter_nm: 600_000 }];
    let targets = [
        p(start.x_nm - 12_000_000, start.y_nm),
        p(via.x_nm - 3_000_000, via.y_nm - 3_000_000),
        p(via.x_nm - 9_000_000, via.y_nm + 2_000_000),
        p(via.x_nm - 9_000_000, via.y_nm - 2_000_000),
    ];
    for mode in [Mode::Walkaround, Mode::Shove, Mode::ShoveVias] {
        for target in targets {
            for flipped in [false, true] {
                let request = Request { mode, fixed: fixed.clone(), layer: back, origin: Some((start, front)), flipped, ..request(&s, via, target) };
                let plan = plan(&s, &request);
                assert_eq!(plan.outcome, Outcome::Reached, "{mode:?} to {target:?}, flipped {flipped}: {plan:?}");
                assert_eq!(
                    plan.points,
                    super::posture::elbow(via, target, Posture::Diagonal, flipped),
                    "{mode:?} to {target:?}, flipped {flipped} runs the plain posture"
                );
                assert!(plan.replacements.is_empty() && plan.via_moves.is_empty(), "{mode:?} to {target:?} displaces nothing");
            }
        }
    }
}

/// A route continued in free space after a fixed segment from a classed pad, with or without a
/// via, keeps the class's preferred width; a route started in free space keeps the board's
/// (#1958).
#[test]
fn a_continued_route_keeps_its_class_width() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    let b = pad(&s, "footprint-8", "1");
    let target = view(&s).net_class_target_for_copper("footprint-8:1").unwrap().unwrap();
    add(&mut s, crate::net_classes::CREATE, json!({"name":"Continued","rules":{"min_track_width_nm":400_000,"preferred_track_width_nm":500_000}}));
    let class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Continued").unwrap().id;
    add(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    let bend = p(b.x_nm, 6_000_000);
    let segment = json!({"kind":"segment","start":b,"end":bend,"layer":layer,"width_nm":500_000});
    let width = |s: &mut Session, fixed: Value| {
        let params = json!({"from":bend,"to":p(-2_000_000, 6_000_000),"layer":layer,"fixed":fixed});
        s.execute(PLAN_ROUTE, &params).unwrap()["route_plan"]["width_nm"].as_i64().unwrap()
    };
    assert_eq!(width(&mut s, json!([segment])), 500_000);
    assert_eq!(width(&mut s, json!([segment, {"kind":"via","at":bend,"diameter_nm":600_000}])), 500_000);
    assert_ne!(width(&mut s, json!([])), 500_000, "free space without a pickup uses board defaults");
}

/// A continuation prepared before its pickup's class minimum rose answers stale, not a width
/// error, with or without class copper under the head; at the current revision the same width is
/// refused.
#[test]
fn a_stale_continuation_is_stale_before_the_new_class_width_applies() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    let b = pad(&s, "footprint-8", "1");
    let target = view(&s).net_class_target_for_copper("footprint-8:1").unwrap().unwrap();
    let bend = p(b.x_nm, 6_000_000);
    let segment = json!({"kind":"segment","start":b,"end":bend,"layer":layer,"width_nm":250_000});
    let started = s.revision();
    let plan = |from: Point, revision: u64| json!({"from":from,"to":p(-2_000_000, 6_000_000),"layer":layer,"fixed":[segment],"width_nm":250_000,"expected_revision":revision});
    assert_ne!(s.execute(PLAN_ROUTE, &plan(bend, started)).unwrap()["route_plan"]["outcome"]["kind"], "stale");
    add(&mut s, crate::net_classes::CREATE, json!({"name":"Raised","rules":{"min_track_width_nm":400_000,"preferred_track_width_nm":500_000}}));
    let class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Raised").unwrap().id;
    add(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    let current = s.revision();
    for head in [bend, b] {
        let reply = s.execute(PLAN_ROUTE, &plan(head, started)).unwrap();
        assert_eq!(reply["revision"], current);
        assert_eq!(reply["route_plan"]["outcome"]["kind"], "stale");
        assert_eq!(reply["route_plan"]["points"], json!([]));
        assert!(matches!(s.execute(PLAN_ROUTE, &plan(head, current)), Err(CommandError::InvalidParams(why)) if why.contains("minimum")));
    }
}
