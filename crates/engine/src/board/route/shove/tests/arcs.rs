//! Shove around native circular copper. Arcs never move: an unlocked neighbour is displaced
//! round one, and a push that only fits by moving copper into one is refused with the arc named.
//! Every accepted plan commits through the same atomic `pcb.add_tracks` transaction it previews.
use super::*;
use crate::board::{
    arc::{ArcTrack, Direction, SET_ARCS, geometry::CONTACT_TOLERANCE_NM},
    geometry::Contour,
    setup::LayerPurpose,
};

const MM: i64 = 1_000_000;
const ARC_WIDTH: i64 = 200_000;
const RAIL_WIDTH: i64 = 500_000;
const CLEARANCE: f64 = 200_000.;

fn nm(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn set_arcs(s: &mut Session, arcs: &[ArcTrack]) {
    s.apply(SET_ARCS, &json!({"board":view(s).target.board,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
}

/// A closed Board Outline rectangle in nanometres.
fn outline(s: &mut Session, [left, top, right, bottom]: [i64; 4]) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [nm(left, top), nm(right, top), nm(right, bottom), nm(left, bottom)];
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":s.revision()})).unwrap();
}

/// A small cap bulging toward the unlocked rail on y = 0, inside the band the rail must
/// leave for the incoming route: its centerline apex is (6.5, -0.9) mm.
fn cap(layer: Uuid) -> ArcTrack {
    ArcTrack {
        id: Uuid::from_u128(0xa1),
        layer,
        width_nm: ARC_WIDTH,
        center: nm(6_500_000, -1_300_000),
        start: nm(6_100_000, -1_300_000),
        end: nm(6_900_000, -1_300_000),
        direction: Direction::Counterclockwise,
    }
}

/// A 50 mm radius cradle under the whole rail, lowest at (5, -0.9) mm and rising to
/// (-1, -0.54) and (11, -0.54) mm. The rail starts 296 µm clear of it but cannot reach the
/// 0.475 mm the incoming route needs without entering the arc's clearance.
fn cradle(layer: Uuid) -> ArcTrack {
    ArcTrack {
        id: Uuid::from_u128(0xa2),
        layer,
        width_nm: ARC_WIDTH,
        center: nm(5 * MM, 49_100_000),
        start: nm(-MM, -538_695),
        end: nm(11 * MM, -538_695),
        direction: Direction::Clockwise,
    }
}

/// Smallest gap from a path of the given width to the arc's exact sweep.
fn gap_to_arc(points: &[Point], width_nm: i64, arc: &ArcTrack) -> f64 {
    let contour = Contour::circular(arc).unwrap();
    points.windows(2).map(|leg| Contour::segment(leg[0], leg[1], width_nm).unwrap().gap(&contour)).fold(f64::INFINITY, f64::min)
}

/// A segment key independent of its stored direction.
fn undirected(a: Point, b: Point) -> (i64, i64, i64, i64) {
    let (a, b) = if (a.x_nm, a.y_nm) <= (b.x_nm, b.y_nm) { (a, b) } else { (b, a) };
    (a.x_nm, a.y_nm, b.x_nm, b.y_nm)
}

/// The stored arcs are unchanged and the exhaustive reference reports no contact, clearance or
/// net conflict between any arc and other copper.
fn assert_arcs_clear(s: &Session, arcs: &[ArcTrack]) {
    assert_eq!(view(s).arc_tracks(), arcs);
    let q = query(s);
    let names: BTreeSet<String> = arcs.iter().map(|arc| arc.id.to_string()).collect();
    for decision in q.exhaustive_pairs().decisions {
        let first = decision.first.map(|i| q.objects()[i].name.clone()).unwrap_or_default();
        let second = q.objects()[decision.second].name.clone();
        if names.contains(&first) || names.contains(&second) {
            assert!(!decision.touches && !decision.clearance_violation && !decision.conflicting_nets, "{first} / {second}: {decision:?}");
        }
    }
}

/// The incoming route pushes the unlocked rail, whose displacement must keep clear of a fixed
/// arc next to it. The resumable job, the synchronous planner and `pcb.plan_route` agree, the
/// arc never appears in the replacements, and the shared transaction publishes exactly the
/// planned legs in one undo step with every arc pair still clear.
#[test]
fn shove_moves_a_rail_around_a_fixed_arc() {
    let mut s = board();
    let rail = add(&mut s, vec![p(0, 0), p(100, 0)], RAIL_WIDTH)[0];
    let arc = cap(copper_layers(&s)[0]);
    set_arcs(&mut s, std::slice::from_ref(&arc));
    assert_arcs_clear(&s, std::slice::from_ref(&arc));
    let request = request(&s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap(), "planning edits nothing");
    assert!(plan.replacements.iter().any(|r| r.track == rail), "{plan:?}");
    assert!(plan.replacements.iter().all(|r| r.track != arc.id));
    assert!(gap_to_arc(&plan.points, request.width_nm, &arc) >= CLEARANCE - CONTACT_TOLERANCE_NM);
    for replacement in &plan.replacements {
        let gap = gap_to_arc(&replacement.points, RAIL_WIDTH, &arc);
        assert!(gap >= CLEARANCE - CONTACT_TOLERANCE_NM, "{replacement:?}: {gap}");
    }

    let context = s.route_planning(view(&s).target).unwrap();
    let mut job = s.prepare_route_plan(&context, request.clone(), MAX_BUDGET).unwrap();
    while !job.step(64) {}
    assert_eq!(job.take_result().unwrap().unwrap(), plan, "the resumable preview matches");
    let command = s
        .execute(
            PLAN_ROUTE,
            &json!({"mode":"shove","from":request.head,"to":request.target,"layer":request.layer,"width_nm":request.width_nm}),
        )
        .unwrap();
    assert_eq!(command["route_plan"]["points"], json!(plan.points));
    assert_eq!(command["route_plan"]["replacements"], json!(plan.replacements));

    commit(&mut s, &request, &plan);
    let legs: BTreeSet<_> = view(&s).tracks().iter().map(|t| undirected(t.start, t.end)).collect();
    for replacement in &plan.replacements {
        for leg in replacement.points.windows(2) {
            assert!(legs.contains(&undirected(leg[0], leg[1])), "committed copper differs from the preview at {leg:?}");
        }
    }
    assert_arcs_clear(&s, &[arc]);
}

/// The rail sits in a cradle arc inside a tight outline, so no displacement can make room for
/// the incoming route. The plan is refused with the arc as its blocker and proposes no edit;
/// the board, revision and history are unchanged.
#[test]
fn an_infeasible_shove_against_an_arc_is_refused_and_names_it() {
    let mut s = board();
    outline(&mut s, [-800_000, -3 * MM, 10_800_000, 3 * MM]);
    add(&mut s, vec![p(0, 0), p(100, 0)], RAIL_WIDTH);
    let arc = cradle(copper_layers(&s)[0]);
    set_arcs(&mut s, std::slice::from_ref(&arc));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let request = request(&s);
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert!(matches!(plan.outcome, Outcome::Blocked { .. }), "{plan:?}");
    assert!(plan.replacements.is_empty() && plan.via_moves.is_empty(), "{plan:?}");
    assert_eq!(plan.blocker.as_deref(), Some(arc.id.to_string().as_str()), "{plan:?}");
    assert_eq!((encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (before, revision));
}

/// A compound route that moves the rail into the cradle's clearance is refused atomically. The
/// interactive job names the arc as the stationary blocker; the shared command publishes
/// nothing and records no Undo step.
#[test]
fn a_compound_route_into_an_arc_is_refused_atomically_and_names_it() {
    let mut s = board();
    let rail = add(&mut s, vec![p(0, 0), p(100, 0)], RAIL_WIDTH)[0];
    let arc = cradle(copper_layers(&s)[0]);
    set_arcs(&mut s, std::slice::from_ref(&arc));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let sunk = [nm(0, 0), nm(500_000, -500_000), nm(9_500_000, -500_000), nm(10 * MM, 0)];
    let params = json!({"board":view(&s).target.board,"layer":copper_layers(&s)[0],"width_nm":250_000,
        "points":[nm(2 * MM, 2 * MM), nm(3 * MM, 2 * MM)],"replacements":[{"track":rail,"points":sunk}],"expected_revision":revision});

    let context = s.copper_preparation(view(&s).target).unwrap();
    let mut job = s.prepare_interactive_route_with(&context, &params).unwrap();
    while !job.step(16) {}
    match job.take_result() {
        Err(CommandError::CopperCollision { blockers }) => assert!(blockers.contains(&arc.id.to_string()), "{blockers:?}"),
        Err(error) => panic!("expected a copper collision naming the arc, got {error:?}"),
        Ok(_) => panic!("the compound route into the arc's clearance was accepted"),
    }
    assert!(s.apply(ADD_TRACKS, &params).is_err());
    assert_eq!((encode_documents(s.snapshot().unwrap()).unwrap(), s.revision()), (before.clone(), revision));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).arc_tracks().is_empty(), "the arcs remain the latest Undo step");
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}
