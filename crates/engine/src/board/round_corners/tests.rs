//! Round track corners through the shared command path. All copper, vias, nets and pairs enter
//! through ordinary commands on the routed fixture, in free space left of its footprints.

use super::{ROUND_CORNERS, arc_end, has_sharp_joint};
use crate::{
    ADD_VIA, CommandError, Session,
    board::{
        arc::{ArcTrack, Direction},
        route_length::MEASURE_ROUTES,
        track::tests::{copper_layers, route, routed_fixture, view},
    },
    nets::{CREATE_PAIR, State, new_pair_id},
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

const MM: i64 = 1_000_000;

/// A point in whole and fractional millimetres, exact to the nanometre.
fn p(x_mm: f64, y_mm: f64) -> Point {
    Point { x_nm: (x_mm * MM as f64).round() as i64, y_nm: (y_mm * MM as f64).round() as i64 }
}

/// Run a revision-checked command against the session's current revision.
fn run(session: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params)
}

/// Route a polyline on `layer` at the default width and return the new segment IDs.
fn add(session: &mut Session, layer: Uuid, points: &[Point]) -> Vec<Uuid> {
    let before: BTreeSet<Uuid> = view(session).tracks().iter().map(|track| track.id).collect();
    route(session, layer, points).unwrap();
    view(session).tracks().iter().map(|track| track.id).filter(|id| !before.contains(id)).collect()
}

/// The first two active persistent nets of the fixture, as `(project, scope, [net, net])`.
fn two_nets(session: &Session) -> (Value, Value, [Uuid; 2]) {
    let project = session.project().unwrap();
    let active: Vec<Uuid> =
        project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).map(|record| record.id).collect();
    assert!(active.len() >= 2, "the routed fixture has two meaningful nets");
    (json!(project.id), json!(project.net_scope()), [active[0], active[1]])
}

/// A persistent net target for via placement and route measurement.
fn target(session: &Session, net: Uuid) -> Value {
    let (project, scope, _) = two_nets(session);
    json!({"kind":"persistent","project":project,"scope":scope,"net":net})
}

/// Place a via at `at`, explicitly on `net` when given.
fn via(session: &mut Session, at: Point, net: Option<Uuid>) {
    let mut params = json!({"at": at});
    if let Some(net) = net {
        params["target"] = target(session, net);
    }
    run(session, ADD_VIA, params).unwrap();
}

/// The board's arcs, in UUID order.
fn arcs(session: &Session) -> Vec<ArcTrack> {
    view(session).arc_tracks().to_vec()
}

/// The exact centerline radius of an arc in nanometres.
fn radius(arc: &ArcTrack) -> f64 {
    (arc.radius_squared_nm2().unwrap() as f64).sqrt()
}

/// Both ends of the given tracks still on the board, as unordered pairs, for comparing
/// shortened segments.
fn segment_ends(session: &Session, ids: &[Uuid]) -> BTreeSet<[(i64, i64); 2]> {
    view(session)
        .tracks()
        .iter()
        .filter(|track| ids.contains(&track.id))
        .map(|track| {
            let mut ends = [(track.start.x_nm, track.start.y_nm), (track.end.x_nm, track.end.y_nm)];
            ends.sort_unstable();
            ends
        })
        .collect()
}

/// Expect an `invalid_params` refusal with this stable reason, and return its message.
fn refusal(result: Result<Value, CommandError>, reason: &str) -> String {
    match result {
        Err(CommandError::InvalidValue { reason: got, message }) => {
            assert_eq!(got, reason, "{message}");
            message
        }
        other => panic!("expected a {reason} refusal, got {other:?}"),
    }
}

/// A 90° corner becomes one clockwise quarter arc tangent to both shortened segments, in one undo
/// step; the dry run reports the same rounding without changing anything; save and reopen keep
/// the exact record; undo restores the sharp corner and redo the arc.
#[test]
fn ninety_degree_corner_becomes_a_tangent_quarter_arc() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    let sharp = s.snapshot().unwrap();
    let (revision, history) = (s.revision(), s.undo.len());

    let preview = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM, "dry_run": true})).unwrap();
    assert!(Arc::ptr_eq(&sharp, &s.snapshot().unwrap()), "a dry run changes nothing");
    assert_eq!((s.revision(), s.undo.len()), (revision, history));
    assert_eq!(preview["round_track_corners"]["added"], json!([]));
    assert_eq!(preview["round_track_corners"]["dry_run"], true);

    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(s.undo.len(), history + 1, "one undo step");
    let report = &reply["round_track_corners"];
    let corner = &report["corners"][0];
    assert_eq!(report["corners"].as_array().unwrap().len(), 1);
    assert_eq!(corner["at"], json!(p(-50., -30.)));
    assert_eq!(corner["radius_nm"], 2 * MM);
    assert_eq!(corner["deflection_deg"], 90.0);
    let mut applied = report.clone();
    let mut previewed = preview["round_track_corners"].clone();
    for value in [&mut applied, &mut previewed] {
        value.as_object_mut().unwrap().remove("added");
        value.as_object_mut().unwrap().remove("dry_run");
    }
    assert_eq!(applied, previewed, "the dry run reports the same rounding");

    let arcs = arcs(&s);
    assert_eq!(arcs.len(), 1);
    let arc = &arcs[0];
    assert_eq!(report["added"], json!([arc.id]));
    // The store keeps one canonical endpoint order, so compare the ends as a set; the
    // quarter-turn length below proves the arc sweeps the short way through the corner.
    assert_eq!(arc.center, p(-52., -28.));
    let ends: BTreeSet<_> = [arc.start, arc.end].into_iter().map(|q| (q.x_nm, q.y_nm)).collect();
    assert_eq!(ends, [(-52 * MM, -30 * MM), (-50 * MM, -28 * MM)].into_iter().collect());
    assert_eq!(arc.width_nm, 250_000);
    assert_eq!(arc.length_nm(), Some(3_141_593), "a quarter turn of 2 mm radius");
    assert_eq!(corner["length_nm"], 3_141_593);
    assert_eq!(corner["replaced_length_nm"], 4 * MM);
    assert_eq!(corner["length_change_nm"], 3_141_593 - 4 * MM);
    let expected: BTreeSet<_> = [[(-60 * MM, -30 * MM), (-52 * MM, -30 * MM)], [(-50 * MM, -28 * MM), (-50 * MM, -20 * MM)]].into_iter().collect();
    assert_eq!(segment_ends(&s, &ids), expected, "both segments end at the arc's tangent points");

    let rounded = s.snapshot().unwrap();
    let saved = encode_documents(rounded.clone()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.arcs, rounded.board.arcs, "save and reopen keep the true arc");
    assert_eq!(reopened.board.tracks, rounded.board.tracks);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).arc_tracks().is_empty());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), encode_documents(sharp).unwrap(), "undo restores the sharp corner");
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved, "redo restores the exact arc");
}

/// A 45° corner rounds to an eighth-turn arc whose radius is a multiple of the track width; the
/// arc stays on its circle and ends on the diagonal segment.
#[test]
fn forty_five_degree_corner_rounds_at_a_multiple_of_the_width() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -40.), p(-50., -40.), p(-40., -30.)]);
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_widths": 4})).unwrap();
    let corner = &reply["round_track_corners"]["corners"][0];
    assert_eq!(corner["radius_nm"], MM, "four widths of 0.25 mm");
    assert_eq!(corner["deflection_deg"], 45.0);
    let arc = arcs(&s).remove(0);
    assert!((radius(&arc) - MM as f64).abs() <= 2., "radius {}", radius(&arc));
    let tangent = (MM as f64 * (std::f64::consts::PI / 8.).tan()).round() as i64;
    assert_eq!(arc.start, Point { x_nm: -50 * MM - tangent, y_nm: -40 * MM });
    let (dx, dy) = (arc.end.x_nm + 50 * MM, arc.end.y_nm + 40 * MM);
    assert!((dx - dy).abs() <= 4 && (dx - tangent * 707_107 / 1_000_000).abs() <= 3, "end {:?} lies on the diagonal", arc.end);
    let eighth = (MM as f64 * std::f64::consts::PI / 4.).round() as i64;
    assert!((arc.length_nm().unwrap() - eighth).abs() <= 2, "length {:?}", arc.length_nm());
    assert_eq!(arc.direction, Direction::Clockwise);
}

/// Both conductors of a differential pair bend around one centre: the inner arc has the
/// requested radius and the outer one that plus the pitch, so the gap stays the same through
/// the bend. The report gives the skew the bend adds to the outer (positive) conductor.
#[test]
fn pair_bends_concentrically_with_constant_gap_and_reports_skew() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let (_, _, [positive, negative]) = two_nets(&s);
    run(&mut s, CREATE_PAIR, json!({"pair": new_pair_id().unwrap(), "name": "USB", "positive": positive, "negative": negative})).unwrap();
    via(&mut s, p(-50., -30.), Some(positive));
    via(&mut s, p(-40.5, -20.), Some(negative));
    let mut ids = add(&mut s, layer, &[p(-50., -30.), p(-40., -30.), p(-40., -22.)]);
    ids.extend(add(&mut s, layer, &[p(-48., -29.5), p(-40.5, -29.5), p(-40.5, -20.)]));

    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})).unwrap();
    let report = &reply["round_track_corners"];
    assert_eq!(report["corners"].as_array().unwrap().len(), 2);
    let pair = &report["pairs"][0];
    assert_eq!(pair["name"], "USB");
    let bend = &pair["bends"][0];
    assert_eq!(bend["inner_at"], json!(p(-40.5, -29.5)));
    assert_eq!(bend["outer_at"], json!(p(-40., -30.)));
    assert_eq!(bend["outer"], "positive");
    assert_eq!(bend["pitch_nm"], 500_000);
    assert_eq!(bend["gap_nm"], 250_000);
    assert_eq!(bend["inner_radius_nm"], MM);
    assert_eq!(bend["outer_radius_nm"], 1_500_000);
    let quarter_pitch = (500_000. * std::f64::consts::FRAC_PI_2).round() as i64;
    let skew = bend["skew_nm"].as_i64().unwrap();
    assert!((skew - quarter_pitch).abs() <= 2, "a quarter turn at 0.5 mm pitch adds {skew} nm");
    assert_eq!(bend["sharp_skew_nm"], MM, "the sharp corner added twice the pitch");
    assert_eq!(bend["positive_minus_negative_nm"], skew);
    assert_eq!(pair["positive_minus_negative_nm"], skew);

    let arcs = arcs(&s);
    assert_eq!(arcs.len(), 2);
    assert_eq!(arcs[0].center, arcs[1].center, "one bend centre");
    assert_eq!(arcs[0].center, p(-41.5, -28.5));
    let (inner, outer) = if radius(&arcs[0]) < radius(&arcs[1]) { (&arcs[0], &arcs[1]) } else { (&arcs[1], &arcs[0]) };
    assert!((radius(inner) - MM as f64).abs() <= 1.);
    assert!((radius(outer) - radius(inner) - 500_000.).abs() <= 1., "constant pitch through the bend");
    let gap = radius(outer) - radius(inner) - (inner.width_nm + outer.width_nm) as f64 / 2.;
    assert!((gap - 250_000.).abs() <= 1., "the gap through the bend is the straight gap, {gap}");
    assert_eq!((inner.start, inner.end), (p(-41.5, -29.5), p(-40.5, -28.5)));
    assert_eq!((outer.start, outer.end), (p(-41.5, -30.), p(-40., -28.5)));
}

/// Selecting only one conductor's corner of a pair whose other conductor also has a selected,
/// non-parallel corner is refused at that corner rather than rounding one side alone.
#[test]
fn pair_corner_without_a_parallel_partner_is_refused() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let (_, _, [positive, negative]) = two_nets(&s);
    run(&mut s, CREATE_PAIR, json!({"pair": new_pair_id().unwrap(), "name": "USB", "positive": positive, "negative": negative})).unwrap();
    via(&mut s, p(-50., -30.), Some(positive));
    via(&mut s, p(-50., -40.), Some(negative));
    let mut ids = add(&mut s, layer, &[p(-50., -30.), p(-40., -30.), p(-40., -22.)]);
    ids.extend(add(&mut s, layer, &[p(-50., -40.), p(-35., -40.), p(-35., -50.)]));
    let before = s.snapshot().unwrap();
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})), "pair_corner_unmatched");
    assert!(message.contains("USB"), "{message}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A radius whose tangent points would run past the segment ends is refused at the corner with
/// the largest radius that fits, and nothing changes.
#[test]
fn radius_that_does_not_fit_is_refused_at_the_corner() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 20 * MM})), "radius_does_not_fit");
    assert!(message.contains("(-50000000, -30000000)"), "{message}");
    assert!(message.contains("the largest radius that fits there is about"), "{message}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 100_000})), "radius_too_small");
    assert!(message.contains("(-50000000, -30000000)"), "{message}");
}

/// An arc that would pass closer to a via than the clearance rule allows, when the sharp corner
/// did not, is refused at the corner; a smaller radius that keeps clearance is accepted.
#[test]
fn arc_breaking_clearance_is_refused_and_a_smaller_radius_fits() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    via(&mut s, p(-51., -29.), None);
    let before = s.snapshot().unwrap();
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM})), "corner_clearance");
    assert!(message.contains("(-50000000, -30000000)"), "{message}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "nothing is rounded");
    run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 300_000})).unwrap();
    assert_eq!(arcs(&s).len(), 1);
}

/// The route-length report counts the new arc exactly: the net total changes by the arc's length
/// minus the two tangent lengths it replaced.
#[test]
fn route_length_changes_by_the_exact_arc_difference() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let (_, _, [net, _]) = two_nets(&s);
    via(&mut s, p(-60., -30.), Some(net));
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    let measure = |s: &mut Session| {
        let target = target(s, net);
        s.execute(MEASURE_ROUTES, &json!({"target": target})).unwrap()["route_length"]["totals"].clone()
    };
    let before = measure(&mut s);
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM})).unwrap();
    let after = measure(&mut s);
    let corner = &reply["round_track_corners"]["corners"][0];
    let change = corner["length_change_nm"].as_i64().unwrap();
    assert_eq!(after["arcs"], 1);
    assert_eq!(after["tracks"], 2);
    assert_eq!(before["length_nm"].as_i64().unwrap(), 20 * MM);
    assert_eq!(after["length_nm"].as_i64().unwrap(), before["length_nm"].as_i64().unwrap() + change);
    assert_eq!(after["length_nm"].as_i64().unwrap(), 16 * MM + 3_141_593, "two 8 mm segments and a 2 mm quarter arc");
}

/// Joints at a via, at a branch and between different widths are left alone and listed; with no
/// corner left to round, the request is refused.
#[test]
fn joints_at_vias_are_skipped_and_reported() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    via(&mut s, p(-50., -30.), None);
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})), "no_corners");
    assert!(message.contains("via"), "{message}");
}

/// The integer end search keeps the end within the record's 1 nm end-on-circle tolerance even
/// when the ideal tangent point is far from the integer grid.
#[test]
fn integer_arc_ends_stay_on_their_circle() {
    let centre = Point { x_nm: 0, y_nm: 0 };
    for (radius, angle) in [(1_000_003_f64, 0.3_f64), (777_777., 1.1), (250_001., 2.9)] {
        let start = Point { x_nm: radius.round() as i64, y_nm: 0 };
        let ideal = (radius * angle.cos(), radius * angle.sin());
        let end = arc_end(centre, start, ideal);
        let arc = ArcTrack {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(2),
            width_nm: 100_000,
            center: centre,
            start,
            end,
            direction: Direction::Clockwise,
        };
        arc.validate().unwrap();
        assert!(((end.x_nm as f64 - ideal.0).hypot(end.y_nm as f64 - ideal.1)) < 3.);
    }
}

/// Only an angle between two selected segments on one layer is a sharp joint; parallel tracks,
/// a straight continuation, one segment alone and an already rounded corner are not.
#[test]
fn a_sharp_joint_needs_an_angle_between_selected_segments() {
    let mut session = routed_fixture();
    let layers = copper_layers(&session);
    let path = add(&mut session, layers[0], &[p(-40., 0.), p(-30., 0.), p(-30., 10.)]);
    let apart = add(&mut session, layers[0], &[p(-40., 20.), p(-30., 20.)]);
    let sharp = |session: &Session, ids: &[Uuid]| {
        let board = view(session);
        has_sharp_joint(&board.tracks().iter().filter(|track| ids.contains(&track.id)).collect::<Vec<_>>())
    };
    assert!(sharp(&session, &path));
    assert!(!sharp(&session, &path[..1]));
    assert!(!sharp(&session, &[path[0], apart[0]]));
    run(&mut session, ROUND_CORNERS, json!({"tracks":path,"radius_nm":MM})).unwrap();
    assert!(!sharp(&session, &path));
}
