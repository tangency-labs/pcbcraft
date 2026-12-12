//! Walkaround around native circular copper: hulls enclose the exact sweep, kept legs clear it
//! by the pair rule (tangency and equality included), other copper layers ignore it, and every
//! plan commits through the same `pcb.add_tracks` transaction it previews.
use super::*;
use crate::board::{
    arc::{ArcTrack, Direction, SET_ARCS, geometry::CONTACT_TOLERANCE_NM},
    route::hull::Hull,
};

const MM: i64 = 1_000_000;
const ARC_WIDTH: i64 = 200_000;
const CLEARANCE: f64 = 200_000.;

/// A right semicircle (through `center.x + radius`) on `layer`.
fn semicircle(id: u128, layer: Uuid, center: Point, radius: i64) -> ArcTrack {
    ArcTrack {
        id: Uuid::from_u128(id),
        layer,
        width_nm: ARC_WIDTH,
        center,
        start: p(center.x_nm, center.y_nm - radius),
        end: p(center.x_nm, center.y_nm + radius),
        direction: Direction::Clockwise,
    }
}

/// A clean two-layer board inside the shared (-5, -5)..(25, 35) mm outline.
fn blank_board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    s
}

/// Store one right semicircle of radius 5 mm centred on (10, 15) mm on the front copper layer.
fn add_arc(s: &mut Session) -> ArcTrack {
    let arc = semicircle(0xa2c, copper_layers(s)[0], p(10 * MM, 15 * MM), 5 * MM);
    let params = json!({"board":view(s).target.board,"arcs":[arc]});
    add(s, SET_ARCS, params);
    arc
}

/// [`blank_board`] with the [`add_arc`] semicircle.
fn arc_board() -> (Session, ArcTrack) {
    let mut s = blank_board();
    let arc = add_arc(&mut s);
    (s, arc)
}

/// The smallest copper gap from a plan's legs to the arc, measured two ways: through the shared
/// contour predicate, and directly from the analytic sweep distance minus both half-widths. The
/// two must agree, so a chord or endpoint substitute would be caught.
fn arc_gap(plan: &Plan, arc: &ArcTrack) -> f64 {
    let contour = Contour::circular(arc).unwrap();
    let sweep = contour.arc_geometry().unwrap();
    let mut smallest = f64::INFINITY;
    for leg in plan.points.windows(2) {
        let shared = Contour::segment(leg[0], leg[1], WIDTH).unwrap().gap(&contour);
        let analytic = sweep.distance_to_segment(leg[0], leg[1]) - sweep.half_width() - WIDTH as f64 / 2.;
        assert!((shared - analytic).abs() <= 1e-3, "leg {leg:?}: shared {shared}, analytic {analytic}");
        smallest = smallest.min(shared);
    }
    smallest
}

/// Every point within the grown radius of the swept centerline lies strictly inside the routing
/// hull, for minor, semicircular and major sweeps in both directions and both postures.
#[test]
fn arc_routing_hulls_enclose_the_whole_sweep() {
    let layer = Uuid::from_u128(7);
    let center = p(4 * MM, -3 * MM);
    let radius = 3 * MM;
    // 60 degrees above +x, rounded to whole nanometres within the 1 nm radial tolerance.
    let sixty = p(center.x_nm + radius / 2, center.y_nm - 2_598_076);
    let arc = |start: Point, end: Point, direction| ArcTrack { id: Uuid::from_u128(1), layer, width_nm: ARC_WIDTH, center, start, end, direction };
    let east = p(center.x_nm + radius, center.y_nm);
    let south = p(center.x_nm, center.y_nm + radius);
    let arcs = [
        semicircle(1, layer, center, radius),
        arc(east, south, Direction::Clockwise),
        arc(east, sixty, Direction::Clockwise),
        arc(east, sixty, Direction::Counterclockwise),
        arc(south, east, Direction::Clockwise),
    ];
    let growth = 337_500.;
    for track in arcs {
        let contour = Contour::circular(&track).unwrap();
        let sweep = *contour.arc_geometry().unwrap();
        let reach = contour.radius + growth;
        for posture in [Posture::Diagonal, Posture::Orthogonal] {
            let hull = Hull::grown(&contour.routing_hull_vertices(), reach, posture).unwrap();
            let sign = if sweep.direction() == Direction::Clockwise { 1. } else { -1. };
            let centerline = (0..=720).map(|step| sweep.point_at_angle(sweep.start_angle() + sign * sweep.sweep() * f64::from(step) / 720.));
            let ends = [track.start, track.end].map(|q| (q.x_nm as f64, q.y_nm as f64));
            for (x, y) in centerline.chain(ends) {
                for k in 0..32 {
                    let angle = f64::from(k) * std::f64::consts::TAU / 32.;
                    let offset = reach - 2.;
                    let q = p((x + offset * angle.cos()).round() as i64, (y + offset * angle.sin()).round() as i64);
                    assert!(hull.inside(q, q).is_some(), "{track:?} {posture:?}: {q:?} escapes {:?}", hull.corners());
                }
            }
        }
    }
}

/// A front-layer route meets the arc's hull, walks round it in 45° legs and keeps the pair
/// clearance from the exact sweep; the identical request on the back layer runs straight
/// through the arc's footprint. Both plans commit through `pcb.add_tracks` without any
/// clearance, short or edge finding against the new copper.
#[test]
fn a_route_walks_around_an_arc_on_its_layer_and_ignores_it_on_another() {
    let (mut s, arc) = arc_board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (head, target) = (p(2 * MM, 15 * MM), p(20 * MM, 15 * MM));
    let request = request(&s, head, target);
    assert_eq!(request.layer, front);
    let detour = plan(&s, &request);
    assert_eq!(detour.outcome, Outcome::Reached, "{detour:?}");
    assert_eq!((detour.points.first(), detour.points.last()), (Some(&head), Some(&target)));
    assert!(detour.points.len() > 2, "the straight line crosses the arc: {:?}", detour.points);
    assert!(detour.probes <= DEFAULT_BUDGET);
    assert_posture(&detour, Posture::Diagonal);
    let gap = arc_gap(&detour, &arc);
    assert!(gap >= CLEARANCE - CONTACT_TOLERANCE_NM, "gap {gap}");
    assert!(gap < CLEARANCE + 10_000., "the detour hugs the arc's hull, gap {gap}");
    commit_and_agree(&mut s, &detour, front, WIDTH);

    let through = plan(&s, &Request { layer: back, ..request });
    assert_eq!(through.outcome, Outcome::Reached, "{through:?}");
    assert_eq!(through.points, [head, target], "front-layer copper is not a back-layer obstacle");
    assert!(arc_gap(&through, &arc) < 0., "the back-layer route crosses the arc's footprint");
    commit_and_agree(&mut s, &through, back, WIDTH);
    assert_eq!(view(&s).arc_tracks(), [arc]);
}

/// The exact sweep, not its chord, sets the limit. A straight leg at exactly the pair clearance
/// from the arc's outermost point stays straight and commits; one nanometre closer the probe
/// reports a violation and the planner detours to at least the clearance. Copper tangency is
/// contact. The same nearer leg on the back layer is clear.
#[test]
fn a_route_at_the_arc_clearance_is_legal_and_one_nanometre_closer_detours() {
    let (mut s, arc) = arc_board();
    let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let reach = ARC_WIDTH / 2 + WIDTH / 2;
    let equal_x = 15 * MM + reach + CLEARANCE as i64;
    let leg = |x: i64| (p(x, 5 * MM), p(x, 25 * MM));
    let q = query(&s);
    let arc_index = q.objects().iter().position(|object| object.name == arc.id.to_string()).unwrap();
    let probe = |x: i64, layer: Uuid| {
        let (a, b) = leg(x);
        q.probe(&Contour::segment(a, b, WIDTH).unwrap(), &[layer], None).unwrap().decisions.into_iter().find(|d| d.second == arc_index)
    };
    let equal = probe(equal_x, front).expect("the leg is within the broad phase");
    assert!((equal.gap_nm - CLEARANCE).abs() <= CONTACT_TOLERANCE_NM, "{equal:?}");
    assert!(!equal.clearance_violation && !equal.touches, "{equal:?}");
    let nearer = probe(equal_x - 1, front).unwrap();
    assert!(nearer.clearance_violation && !nearer.touches, "{nearer:?}");
    let tangent = probe(15 * MM + reach, front).unwrap();
    assert!(tangent.touches && tangent.gap_nm <= 0., "{tangent:?}");
    assert!(probe(equal_x - 1, back).is_none());

    let (head, target) = leg(equal_x);
    let straight = plan(&s, &request(&s, head, target));
    assert_eq!(straight.outcome, Outcome::Reached, "{straight:?}");
    assert_eq!(straight.points, [head, target]);
    assert!((arc_gap(&straight, &arc) - CLEARANCE).abs() <= CONTACT_TOLERANCE_NM);

    let (head, target) = leg(equal_x - 1);
    let detour = plan(&s, &request(&s, head, target));
    assert_eq!(detour.outcome, Outcome::Reached, "{detour:?}");
    assert_ne!(detour.points, [head, target]);
    assert!(arc_gap(&detour, &arc) >= CLEARANCE - CONTACT_TOLERANCE_NM);
    let other = plan(&s, &Request { layer: back, ..request(&s, head, target) });
    assert_eq!(other.points, [head, target]);

    commit_and_agree(&mut s, &straight, front, WIDTH);
}

/// The resumable planning job, the synchronous planner and `pcb.plan_route` return the same
/// route round the arc, and the interactive copper job publishes exactly those legs in one
/// undo step that Undo/Redo restore byte for byte. A stale prepared edit cannot publish.
#[test]
fn arc_route_preview_and_commit_agree() {
    let (mut s, arc) = arc_board();
    let front = copper_layers(&s)[0];
    let (head, target) = (p(2 * MM, 14 * MM), p(20 * MM, 17 * MM));
    let request = request(&s, head, target);
    let expected = plan(&s, &request);
    assert_eq!(expected.outcome, Outcome::Reached, "{expected:?}");
    assert!(arc_gap(&expected, &arc) >= CLEARANCE - CONTACT_TOLERANCE_NM);

    let context = s.route_planning(view(&s).target).unwrap();
    let mut job = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
    while !job.step(3) {}
    assert_eq!(job.take_result().unwrap().unwrap(), expected);
    let command = s.execute(PLAN_ROUTE, &json!({"from":head,"to":target,"layer":front,"width_nm":WIDTH})).unwrap();
    assert_eq!(command["route_plan"]["points"], json!(expected.points));

    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = json!({"board":view(&s).target.board,"layer":front,"width_nm":WIDTH,"points":expected.points,"expected_revision":revision});
    let preparation = s.copper_preparation(view(&s).target).unwrap();
    let mut edit = s.prepare_interactive_route_with(&preparation, &params).unwrap();
    while !edit.step(5) {}
    let prepared = edit.take_result().unwrap().unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "preparation edits nothing");
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let legs: Vec<_> = view(&s).tracks().iter().map(|t| [t.start, t.end]).collect();
    let mut planned: Vec<_> = expected.points.windows(2).map(|leg| [leg[0], leg[1]]).collect();
    let mut committed = legs.clone();
    planned.sort_by_key(|[a, b]| (a.x_nm, a.y_nm, b.x_nm, b.y_nm));
    committed.sort_by_key(|[a, b]| (a.x_nm, a.y_nm, b.x_nm, b.y_nm));
    assert_eq!(committed, planned);
    assert_eq!(view(&s).arc_tracks(), [arc]);
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);

    let stale = s.copper_preparation(view(&s).target).unwrap();
    let mut late = s
        .prepare_interactive_route_with(
            &stale,
            &json!({"layer":front,"width_nm":WIDTH,"points":[p(2 * MM, 30 * MM), p(8 * MM, 30 * MM)],"expected_revision":s.revision()}),
        )
        .unwrap();
    while !late.step(64) {}
    let late = late.take_result().unwrap().unwrap();
    s.apply("project.rename", &json!({"name":"Changed after preparing"})).unwrap();
    assert!(s.commit_copper_edit(late).is_err());
}

/// A captured arc board prepares its copper across bounded polls instead of one whole-board
/// step: with a budget of one it needs at least two walk units per routed node, then publishes
/// the same objects, and the same route round the arc, as the synchronous arc-aware query.
#[test]
fn arc_board_preparation_resumes_in_bounded_steps_and_matches_the_synchronous_query() {
    let mut s = board();
    add(&mut s, ADD_VIA, json!({"at":p(4 * MM, 25 * MM),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let arc = add_arc(&mut s);
    let context = s.copper_preparation(view(&s).target).unwrap();
    let mut preparation = crate::board::clearance::preparation::Preparation::new(context.source().clone());
    let mut steps = 1;
    let prepared = loop {
        if let Some(query) = preparation.step(1).unwrap() {
            break query;
        }
        steps += 1;
        assert!(steps < 100_000, "preparation must finish");
    };
    let routed = view(&s).tracks().len() + view(&s).vias().len() + view(&s).arc_tracks().len();
    assert!(steps > 2 * routed, "{steps} polls for {routed} routed nodes");
    let cached = preparation.cached().unwrap().unwrap();
    assert!(std::sync::Arc::ptr_eq(&cached, &prepared));

    let synchronous = query(&s);
    assert!(prepared.objects().iter().any(|object| object.name == arc.id.to_string()));
    assert_eq!(format!("{:?}", prepared.objects()), format!("{:?}", synchronous.objects()));
    let request = request(&s, p(2 * MM, 15 * MM), p(20 * MM, 15 * MM));
    let expected = plan(&s, &request);
    assert!(expected.points.len() > 2, "the route detours round the arc: {:?}", expected.points);
    assert_eq!(s.plan_route(&prepared, &request, DEFAULT_BUDGET, &|| false).unwrap(), expected);
}

/// Both direct and prepared track moves preserve circular copper and undo together with it.
#[test]
fn direct_and_prepared_track_moves_preserve_arc_boards() {
    let mut s = blank_board();
    let front = copper_layers(&s)[0];
    add(&mut s, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH,"points":[p(0, 30 * MM), p(4 * MM, 30 * MM)]}));
    let track = view(&s).tracks()[0].id;
    let arc = add_arc(&mut s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for prepared in [false, true] {
        let moved = json!({"board":view(&s).target.board,"tracks":[track],"dx_nm":MM,"dy_nm":0,"expected_revision":s.revision()});
        if prepared {
            let context = s.copper_preparation(view(&s).target).unwrap();
            let mut job = s.prepare_copper_edit_with(&context, crate::MOVE_TRACKS, &moved).unwrap();
            while !job.step(5) {}
            let edit = job.take_result().unwrap().unwrap();
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
            s.commit_copper_edit(edit).unwrap();
        } else {
            s.apply(crate::MOVE_TRACKS, &moved).unwrap();
        }
        assert_eq!(view(&s).tracks()[0].start, p(MM, 30 * MM));
        assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// [`blank_board`] with an 8 x 8 grid of separate front-layer semicircles of radius 0.5 mm.
fn many_arc_board() -> (Session, Vec<ArcTrack>) {
    let mut s = blank_board();
    let front = copper_layers(&s)[0];
    let arcs: Vec<_> =
        (0..64_i64).map(|k| semicircle(0x1000 + k as u128, front, p((1 + 2 * (k % 8)) * MM, (2 + 2 * (k / 8)) * MM), MM / 2)).collect();
    let board = view(&s).target.board;
    add(&mut s, SET_ARCS, json!({"board":board,"arcs":arcs}));
    (s, arcs)
}

/// Prepare a back-layer route under the [`many_arc_board`] grid with via inspection, stepping
/// the copper job by `budget` until it finishes. Returns the job's step count with the result.
fn prepare_arc_route(s: &Session, budget: usize) -> (usize, crate::board::track::preparation::PreparedCopperEdit) {
    let back = copper_layers(s)[1];
    let params = json!({"board":view(s).target.board,"layer":back,"width_nm":WIDTH,
        "points":[p(-2 * MM, 2 * MM), p(18 * MM, 2 * MM)],"expected_revision":s.revision()});
    let preparation = s.copper_preparation(view(s).target).unwrap();
    let mut job = s.prepare_interactive_route_with(&preparation, &params).unwrap().with_via_inspection();
    let mut steps = 1;
    while !job.step(budget) {
        steps += 1;
        assert!(steps < 1_000_000, "the job must finish");
    }
    (steps, job.take_result().unwrap().unwrap())
}

/// The arc-aware contact checks of a route job honour the job's budget: with a budget of one
/// the job yields at least once per routed node, while an unlimited budget finishes in a few
/// steps. Both publish the same route, keep every arc and return routed inspection equal to
/// ordinary inspection of the committed board. Cancelling mid-walk publishes nothing.
#[test]
fn arc_route_contacts_advance_by_budget_and_match_an_unlimited_budget() {
    let (mut s, arcs) = many_arc_board();
    let before = s.snapshot().unwrap();
    let back = copper_layers(&s)[1];
    let params = json!({"board":view(&s).target.board,"layer":back,"width_nm":WIDTH,
        "points":[p(-2 * MM, 2 * MM), p(18 * MM, 2 * MM)],"expected_revision":s.revision()});
    let preparation = s.copper_preparation(view(&s).target).unwrap();
    let mut canceled = s.prepare_interactive_route_with(&preparation, &params).unwrap();
    for _ in 0..16 {
        assert!(!canceled.step(1), "a budget of one cannot finish the arc walk this early");
    }
    canceled.cancellation().store(true, std::sync::atomic::Ordering::Release);
    assert!(canceled.step(1));
    assert!(canceled.take_result().unwrap().is_none());
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let routed = |s: &Session| {
        let mut legs: Vec<_> = view(s).tracks().iter().map(|t| (t.layer, t.start.x_nm, t.start.y_nm, t.end.x_nm, t.end.y_nm, t.width_nm)).collect();
        legs.sort_unstable();
        legs
    };
    let (bounded_steps, bounded) = prepare_arc_route(&s, 1);
    assert!(bounded_steps > arcs.len(), "{bounded_steps} steps for {} arcs", arcs.len());
    let inspected = s.commit_copper_edit_with_via_inspection(bounded).unwrap();
    assert_eq!(inspected, s.inspect());
    let bounded_route = routed(&s);
    assert_eq!(bounded_route.len(), 1);
    assert_eq!(view(&s).arc_tracks(), arcs);

    s.apply("edit.undo", &json!({})).unwrap();
    let (unlimited_steps, unlimited) = prepare_arc_route(&s, usize::MAX);
    assert!(unlimited_steps < bounded_steps, "{unlimited_steps} unlimited steps, {bounded_steps} bounded");
    assert_eq!(s.commit_copper_edit_with_via_inspection(unlimited).unwrap(), s.inspect());
    assert_eq!(routed(&s), bounded_route);
    assert_eq!(view(&s).arc_tracks(), arcs);
}
