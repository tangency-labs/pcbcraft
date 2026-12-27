//! Round track corners through the shared command path. All copper, vias, nets and pairs enter
//! through ordinary commands on the routed fixture, in free space left of its footprints.

use super::{Corner, ROUND_CORNERS, arc_end, has_sharp_joint, match_corners, parallel_pairs};
use crate::{
    ADD_VIA, CommandError, Session,
    board::{
        arc::{ArcTrack, Direction},
        route_length::MEASURE_ROUTES,
        setup::LayerPurpose,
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
    assert_eq!(bend["positive_minus_negative_change_nm"], skew - MM, "the positive conductor shortens more than the negative one");
    assert_eq!(pair["positive_minus_negative_change_nm"], skew - MM);
    assert!(skew - MM < -214_000 && skew - MM > -215_000, "{skew}");
    let change = |net: Uuid| {
        let row = report["corners"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["at"] == json!(if net == positive { p(-40., -30.) } else { p(-40.5, -29.5) }));
        row.unwrap()["length_change_nm"].as_i64().unwrap()
    };
    assert!((change(positive) - change(negative) - (skew - MM)).abs() <= 1, "the change matches the conductors' own length changes");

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

/// When the only corner has a via on it, nothing is left to round: the request is refused with
/// `no_corners` and the message says the via is why.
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

/// The fixture with a differential pair on its two nets, and its front copper layer:
/// `(session, layer, positive, negative)`.
fn paired() -> (Session, Uuid, Uuid, Uuid) {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let (_, _, [positive, negative]) = two_nets(&s);
    run(&mut s, CREATE_PAIR, json!({"pair": new_pair_id().unwrap(), "name": "USB", "positive": positive, "negative": negative})).unwrap();
    (s, layer, positive, negative)
}

/// A pair corner that stays sharp, here because of a via on it, keeps the matching corner of the
/// other conductor sharp too. Selecting one conductor alone still rounds it.
#[test]
fn a_skipped_pair_corner_keeps_its_partner_sharp() {
    let (mut s, layer, positive, negative) = paired();
    via(&mut s, p(-40., -30.), Some(positive));
    via(&mut s, p(-40.5, -20.), Some(negative));
    let outer = add(&mut s, layer, &[p(-50., -30.), p(-40., -30.), p(-40., -22.)]);
    let inner = add(&mut s, layer, &[p(-48., -29.5), p(-40.5, -29.5), p(-40.5, -20.)]);
    let both: Vec<Uuid> = outer.iter().chain(&inner).copied().collect();
    let before = s.snapshot().unwrap();
    refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": both, "radius_nm": MM})), "no_corners");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let free = add(&mut s, layer, &[p(-60., -50.), p(-50., -50.), p(-50., -40.)]);
    let all: Vec<Uuid> = both.iter().chain(&free).copied().collect();
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": all, "radius_nm": MM, "dry_run": true})).unwrap();
    let report = &reply["round_track_corners"];
    assert_eq!(report["corners"].as_array().unwrap().len(), 1);
    assert_eq!(report["corners"][0]["at"], json!(p(-50., -50.)));
    assert_eq!(
        report["skipped"],
        json!([{"at": p(-40.5, -29.5), "layer": layer, "reason": "pair_partner"}, {"at": p(-40., -30.), "layer": layer, "reason": "via"}])
    );

    run(&mut s, ROUND_CORNERS, json!({"tracks": inner, "radius_nm": MM})).unwrap();
    assert_eq!(arcs(&s).len(), 1);
}

/// With several parallel corners on each conductor, the partners are the ones that leave no
/// corner a far partner: not the single nearest two, which would leave a 5 mm pitch for the rest.
#[test]
fn pair_corners_match_as_a_whole_instead_of_nearest_first() {
    let (mut s, layer, positive, negative) = paired();
    let mut ids = Vec::new();
    for (net, x, y) in [(positive, 0., 0.), (positive, 3., -3.), (negative, -2., 2.), (negative, 1., -1.)] {
        let (x, y) = (x - 50., y - 30.);
        via(&mut s, p(x - 3., y), Some(net));
        ids.extend(add(&mut s, layer, &[p(x - 3., y), p(x, y), p(x, y + 3.)]));
    }
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 500_000})).unwrap();
    let bends = reply["round_track_corners"]["pairs"][0]["bends"].as_array().unwrap();
    assert_eq!(bends.len(), 2);
    for bend in bends {
        assert_eq!((&bend["pitch_nm"], &bend["outer_radius_nm"]), (&json!(2 * MM), &json!(2_500_000)));
    }
    assert_eq!(arcs(&s).len(), 4);
}

/// The matching moves an earlier choice when a later corner needs it, and names the corner that
/// cannot get a partner at all.
#[test]
fn corner_matching_gives_up_a_near_partner_for_a_complete_match() {
    let edges = [(0, 10), (1, 10), (0, 11)];
    let mate = match_corners(&edges, 3, &[0, 1, 10, 11]).unwrap();
    assert_eq!((mate[&0], mate[&1], mate[&10], mate[&11]), (11, 10, 1, 0));
    // Only corner 2 needs a partner, so the nearer pair of two optional corners gives way; 3 keeps
    // its partner when it is needed too.
    let optional = [(3, 12), (2, 12)];
    assert_eq!(match_corners(&optional, 2, &[2]).unwrap(), [(2, 12), (12, 2)].into_iter().collect());
    assert_eq!(match_corners(&optional, 2, &[3, 2]), Err(2));
    assert_eq!(match_corners(&edges, 2, &[0, 1, 10]), Err(1));
    assert_eq!(match_corners(&edges, 1, &[0]).unwrap(), [(0, 10), (10, 0)].into_iter().collect());
}

/// For a pair, the radius a refusal offers is the inner one the request takes, so using it works.
#[test]
fn the_offered_pair_radius_leaves_room_for_the_pitch() {
    let (mut s, layer, positive, negative) = paired();
    via(&mut s, p(-40., -18.), Some(positive));
    via(&mut s, p(-48., -29.5), Some(negative));
    let mut ids = add(&mut s, layer, &[p(-41.2, -30.), p(-40., -30.), p(-40., -18.)]);
    ids.extend(add(&mut s, layer, &[p(-48., -29.5), p(-40.5, -29.5), p(-40.5, -20.)]));
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})), "radius_does_not_fit");
    assert!(message.contains("about 700000 nm"), "{message}");
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_widths": 4})), "radius_does_not_fit");
    assert!(message.contains("about 2.8 track widths") || message.contains("about 2.799 track widths"), "{message}");
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 700_000})).unwrap();
    assert_eq!(reply["round_track_corners"]["pairs"][0]["bends"][0]["outer_radius_nm"], 1_200_000);
}

/// A bend so shallow that its arc could not be exported is refused in preview and apply; the same
/// bend takes a larger radius, whose arc the Gerber writer plots.
#[test]
fn an_arc_too_short_to_export_is_refused() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-61., -30.), p(-60., -30.), p(-59., -29.999)]);
    let before = s.snapshot().unwrap();
    for dry_run in [true, false] {
        let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM, "dry_run": dry_run})), "arc_too_short");
        assert!(message.contains("(-60000000, -30000000)"), "{message}");
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 3 * MM})).unwrap();
    assert!(crate::board::fabrication::plottable_arc(&arcs(&s)[0]));

    let ids = add(&mut s, layer, &[p(-61., -20.), p(-60., -20.), Point { x_nm: -59 * MM, y_nm: -20 * MM + 10 }]);
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})), "arc_too_short");
    assert!(message.ends_with("leave this corner out") && !message.contains("roughly"), "{message}");
}

/// A via that only touched the middle of a leg is not left behind when the arc consumes both
/// legs; a radius that keeps the leg under the via is accepted.
#[test]
fn consuming_both_legs_cannot_drop_a_via() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-59., -30.), p(-59., -29.)]);
    run(&mut s, ADD_VIA, json!({"at": p(-59.5, -30.4), "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    let before = s.snapshot().unwrap();
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})), "corner_disconnects");
    assert!(message.contains("via"), "{message}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 500_000})).unwrap();
    assert_eq!(arcs(&s).len(), 1);
}

/// A closed square on the Board Outline layer around `centre`.
fn outline(session: &mut Session, centre: Point, half_nm: i64) {
    let layer = view(session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(x, y)| Point { x_nm: centre.x_nm + x * half_nm, y_nm: centre.y_nm + y * half_nm });
    run(session, crate::ADD_DRAWING, json!({"layer": layer, "points": points, "closed": true})).unwrap();
}

/// An arc that would run into a cutout beside the corner is refused in preview and apply, though
/// the sharp corner passes it; without the cutout the same bend rounds.
#[test]
fn an_arc_across_a_cutout_is_refused() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    outline(&mut s, p(0., 0.), 90 * MM);
    run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM, "dry_run": true})).unwrap();
    outline(&mut s, p(-50.586, -29.414), 100_000);
    let before = s.snapshot().unwrap();
    for dry_run in [true, false] {
        let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM, "dry_run": dry_run})), "corner_edge_clearance");
        assert!(message.contains("(-50000000, -30000000)"), "{message}");
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A leg that already crosses the board edge does not excuse an arc that newly crosses a cutout;
/// without the cutout, the old crossing alone does not block the bend.
#[test]
fn an_old_edge_crossing_does_not_hide_a_new_one() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    outline(&mut s, p(0., 0.), 55 * MM);
    run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM, "dry_run": true})).unwrap();
    outline(&mut s, p(-50.586, -29.414), 100_000);
    refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM})), "corner_edge_clearance");
}

/// A branch with many legs still shows pair matching the corner between the two that run with
/// the other conductor, so that conductor stays sharp and the rest of the selection rounds.
#[test]
fn a_branch_with_many_legs_keeps_its_pair_partner_sharp() {
    let (mut s, layer, positive, negative) = paired();
    via(&mut s, p(-40., -22.), Some(positive));
    via(&mut s, p(-40.5, -20.), Some(negative));
    let mut ids = add(&mut s, layer, &[p(-50., -30.), p(-40., -30.), p(-40., -22.)]);
    for step in 0..16 {
        let angle = f64::from(step - 8) * 10_f64.to_radians() - std::f64::consts::FRAC_PI_4;
        ids.extend(add(&mut s, layer, &[p(-40., -30.), p(-40. + 2. * angle.cos(), -30. + 2. * angle.sin())]));
    }
    ids.extend(add(&mut s, layer, &[p(-48., -29.5), p(-40.5, -29.5), p(-40.5, -20.)]));
    ids.extend(add(&mut s, layer, &[p(-60., -50.), p(-50., -50.), p(-50., -40.)]));
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM, "dry_run": true})).unwrap();
    let report = &reply["round_track_corners"];
    assert_eq!(report["corners"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["skipped"],
        json!([{"at": p(-40.5, -29.5), "layer": layer, "reason": "pair_partner"}, {"at": p(-40., -30.), "layer": layer, "reason": "branch"}])
    );
}

/// Tests between corners and the pairs they give are both limited, and a selection over either
/// limit is refused.
#[test]
fn too_many_parallel_corner_pairs_are_refused() {
    let layer = Uuid::from_u128(1);
    let corner = |x: f64, y: f64| Corner::new(p(x, y), layer, 250_000, (0, p(x - 5., y)), (1, p(x, y + 5.))).unwrap();
    let corners: Vec<Corner> = (0..6).map(|step| corner(f64::from(step), -f64::from(step))).collect();
    let (positive, negative) = ([0, 2, 4], [1, 3, 5]);
    let pairs = |corners: &[Corner], mut budget: usize, limit: usize| parallel_pairs(corners, &positive, &negative, &mut budget, limit);
    let edges = pairs(&corners, 9, 9).unwrap();
    assert_eq!((edges.len(), edges[0], edges[8]), (9, (0, 1), (0, 5)));
    refusal(pairs(&corners, 9, 8).map(|_| Value::Null), "too_many_corners");
    refusal(pairs(&corners, 8, 9).map(|_| Value::Null), "too_many_corners");

    // Corners on different layers are never tested, so they cost nothing.
    let mut split = corners;
    for index in negative {
        split[index].layer = Uuid::from_u128(2);
    }
    assert!(pairs(&split, 0, 9).unwrap().is_empty());
}

/// A positive straight remainder is kept and does not count as length replaced by the arc.
#[test]
fn a_preserved_segment_rest_does_not_count_as_replaced_length() {
    let (mut s, layer, positive, negative) = paired();
    via(&mut s, p(-40., -18.), Some(positive));
    via(&mut s, p(-48., -29.5), Some(negative));
    let outer = add(&mut s, layer, &[Point { x_nm: -41_500_001, y_nm: -30 * MM }, p(-40., -30.), p(-40., -18.)]);
    let inner = add(&mut s, layer, &[p(-48., -29.5), p(-40.5, -29.5), p(-40.5, -20.)]);
    let both: Vec<Uuid> = outer.iter().chain(&inner).copied().collect();
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": both, "radius_nm": MM, "dry_run": true})).unwrap();
    let report = &reply["round_track_corners"];
    assert_eq!(report["removed"].as_array().unwrap().len(), 0);
    let row = report["corners"].as_array().unwrap().iter().find(|row| row["at"] == json!(p(-40., -30.))).unwrap();
    assert_eq!(row["replaced_length_nm"], 3_000_000);
    assert_eq!(report["pairs"][0]["bends"][0]["sharp_skew_nm"], 1_000_000);
}

/// An arc that would enter a footprint area forbidding tracks, which both segments pass, is
/// refused at its corner.
#[test]
fn an_arc_into_a_track_keepout_is_refused() {
    use crate::board::{
        definition,
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let ids = add(&mut s, layer, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)]);
    let origin = view(&s).footprints().next().unwrap().position;
    let mut project = (*s.snapshot().unwrap()).clone();
    let centre = p(-50.586, -29.414);
    let boundary = [(-1, -1), (1, -1), (1, 1), (-1, 1)]
        .map(|(x, y)| Point { x_nm: centre.x_nm - origin.x_nm + x * 100_000, y_nm: centre.y_nm - origin.y_nm + y * 100_000 })
        .to_vec();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = definition::CURRENT_FORMAT.into();
        definition.rule_areas = vec![RuleArea {
            id: "fence".into(),
            name: Some("Fence".into()),
            boundary: boundary.clone(),
            holes: Vec::new(),
            layers: vec![CopperSelector::Mounting],
            disallow: vec![Restriction::Tracks],
            allow_pad_nets: Vec::new(),
        }];
    }
    s.open_snapshot(Arc::new(project));
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 2 * MM, "dry_run": true})), "corner_keepout");
    assert!(message.contains("Fence") && message.contains("(-50000000, -30000000)"), "{message}");
    run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": 300_000})).unwrap();
}

/// Converting 4 selected 45° mitres to 1 mm arcs produces 4 tangent arcs, removes the 4 mitre
/// segments, introduces no new DRC finding, leaves the board untouched on dry run, and restores
/// the exact 4 mitres in one undo step.
#[test]
fn four_selected_mitres_convert_to_one_mm_arcs_without_new_drc_and_undo() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    // Four mitred bends in open space: two exact 1 mm chamfers (s = 1 mm) and two shorter 0.5 mm
    // chamfers (s = 0.5 mm) forming a continuous 4-mitre meander.
    let meander = [
        p(-70., -40.),
        p(-61., -40.),
        p(-60., -39.), // mitre 1 (s = 1 mm, apex (-60, -40))
        p(-60., -31.),
        p(-59., -30.), // mitre 2 (s = 1 mm, apex (-60, -30))
        p(-50.5, -30.),
        p(-50., -29.5), // mitre 3 (s = 0.5 mm, apex (-50, -30))
        p(-50., -20.5),
        p(-49.5, -20.), // mitre 4 (s = 0.5 mm, apex (-50, -20))
        p(-40., -20.),
    ];
    let ids = add(&mut s, layer, &meander);
    assert_eq!(ids.len(), 9);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_drc = view(&s).check_design(crate::board::drc::Rules::default()).violations.len();
    let revision = s.revision();

    // Dry run reports 4 mitre conversions and 4 removed mitre segments without changing the board.
    let dry = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM, "dry_run": true})).unwrap();
    let dry_report = &dry["round_track_corners"];
    assert_eq!(dry_report["dry_run"], true);
    assert_eq!(dry_report["added"].as_array().unwrap().len(), 0);
    assert_eq!(dry_report["corners"].as_array().unwrap().len(), 4);
    assert_eq!(dry_report["removed"].as_array().unwrap().len(), 4);
    for row in dry_report["corners"].as_array().unwrap() {
        assert_eq!(row["radius_nm"], MM);
        assert_eq!(row["deflection_deg"], 90.0);
        assert!(row.get("mitre").and_then(Value::as_str).is_some(), "expected mitre track id on {row}");
    }
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // Apply in one undo step.
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})).unwrap();
    let report = &reply["round_track_corners"];
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(report["added"].as_array().unwrap().len(), 4);
    assert_eq!(report["corners"].as_array().unwrap().len(), 4);
    assert_eq!(report["removed"].as_array().unwrap().len(), 4);
    assert_eq!(view(&s).arc_tracks().len(), 4);
    for arc in view(&s).arc_tracks() {
        arc.validate().unwrap();
        let dx = (arc.start.x_nm - arc.center.x_nm) as f64;
        let dy = (arc.start.y_nm - arc.center.y_nm) as f64;
        assert!((dx.hypot(dy) - MM as f64).abs() <= 2.0, "arc radius mismatch: {arc:?}");
    }
    let after_drc = view(&s).check_design(crate::board::drc::Rules::default()).violations.len();
    assert_eq!(after_drc, before_drc, "mitre conversion introduced new DRC violations");

    // One undo restores the exact 4 mitres byte-identically.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 0);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Mitre conversion checks clearance and fit against the actual original mitred copper (not a
/// synthetic sharp corner), refuses all-or-nothing, skips branches/vias, does not collapse
/// S-bends or 180° U-turns, and keeps long 45° diagonal runs as two separate 45° arcs.
#[test]
fn mitre_conversion_checks_clearance_fit_and_non_mitre_cases() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    // Mitre at apex (-50, -30) with chamfer from (-51, -30) to (-50, -29).
    // Straight chamfer midpoint is (-50.5, -29.5); 1 mm arc midpoint bows outward to (-50.293, -29.707).
    let mitre = add(&mut s, layer, &[p(-60., -30.), p(-51., -30.), p(-50., -29.), p(-50., -20.)]);
    // Place an obstacle track outside the chamfer near the virtual apex so it clears the mitre
    // segment cleanly (~0.386 mm copper gap > 0.20 mm clearance) but is violated by the
    // outward-bowing 1 mm tangent arc (~0.094 mm copper gap < 0.20 mm clearance).
    let _blocker = add(&mut s, layer, &[p(-50.05, -30.5), p(-50.05, -29.95)]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let msg = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": mitre, "radius_nm": MM})), "corner_clearance");
    assert!(msg.contains("(-50000000, -30000000)"), "{msg}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // Radius too large for the adjacent legs is refused with `radius_does_not_fit`.
    let short_legs = add(&mut s, layer, &[p(-62., -45.), p(-61., -45.), p(-60., -44.), p(-60., -43.)]);
    let fit_msg = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": short_legs, "radius_nm": 5 * MM})), "radius_does_not_fit");
    assert!(fit_msg.contains("(-60000000, -45000000)"), "{fit_msg}");

    // An S-bend / jog (opposite turns) is NOT a mitre: it rounds as 2 separate 45° arcs.
    let jog = add(&mut s, layer, &[p(-70., -55.), p(-65., -55.), p(-64., -54.), p(-59., -54.)]);
    let jog_reply = run(&mut s, ROUND_CORNERS, json!({"tracks": jog, "radius_nm": MM, "dry_run": true})).unwrap();
    assert_eq!(jog_reply["round_track_corners"]["corners"].as_array().unwrap().len(), 2);
    assert!(jog_reply["round_track_corners"]["corners"].as_array().unwrap().iter().all(|c| c.get("mitre").is_none()));

    // A 180° U-turn is NOT a mitre: it rounds as 2 separate 90° arcs.
    let uturn = add(&mut s, layer, &[p(-70., -65.), p(-60., -65.), p(-60., -62.), p(-70., -62.)]);
    let uturn_reply = run(&mut s, ROUND_CORNERS, json!({"tracks": uturn, "radius_nm": MM, "dry_run": true})).unwrap();
    assert_eq!(uturn_reply["round_track_corners"]["corners"].as_array().unwrap().len(), 2);
    assert!(uturn_reply["round_track_corners"]["corners"].as_array().unwrap().iter().all(|c| c.get("mitre").is_none()));

    // A long 45° diagonal run (s_in = s_out = 5 mm) with 1 mm radius stays 2 separate 45° arcs.
    let long_diag = add(&mut s, layer, &[p(-80., -80.), p(-70., -80.), p(-65., -75.), p(-65., -65.)]);
    let diag_reply = run(&mut s, ROUND_CORNERS, json!({"tracks": long_diag, "radius_nm": MM, "dry_run": true})).unwrap();
    assert_eq!(diag_reply["round_track_corners"]["corners"].as_array().unwrap().len(), 2);
    assert!(diag_reply["round_track_corners"]["corners"].as_array().unwrap().iter().all(|c| c.get("mitre").is_none()));
}

/// Differential-pair mitred bends collapse together into concentric tangent arcs keeping constant
/// gap through the bend, and undo restores both conductors' mitres.
#[test]
fn differential_pair_mitre_converts_to_concentric_arcs() {
    let (mut s, layer, positive, negative) = paired();
    via(&mut s, p(-40., -20.), Some(positive));
    via(&mut s, p(-50., -29.5), Some(negative));
    // Constant 0.5 mm pitch along incoming, 45° mitre, and outgoing legs:
    // outer apex (-40, -30) with chamfer 1.2 mm; inner apex (-40.5, -29.5) with chamfer
    // 1.2 - 0.5*(sqrt(2)-1) ≈ 0.907107 mm so the diagonal gap is also 0.5 mm.
    let shift = (500_000.0 * (std::f64::consts::SQRT_2 - 1.0)).round() as i64;
    let outer = add(&mut s, layer, &[p(-50., -30.), p(-41.2, -30.), p(-40., -28.8), p(-40., -20.)]);
    let inner = add(
        &mut s,
        layer,
        &[
            p(-50., -29.5),
            Point { x_nm: -41_200_000 - shift, y_nm: -29_500_000 },
            Point { x_nm: -40_500_000, y_nm: -28_800_000 + shift },
            p(-40.5, -20.),
        ],
    );
    let both: Vec<Uuid> = outer.iter().chain(&inner).copied().collect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();

    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": both, "radius_nm": MM})).unwrap();
    let report = &reply["round_track_corners"];
    assert_eq!(report["corners"].as_array().unwrap().len(), 2);
    assert_eq!(report["removed"].as_array().unwrap().len(), 2);
    assert_eq!(report["pairs"][0]["bends"].as_array().unwrap().len(), 1);
    assert_eq!(report["pairs"][0]["bends"][0]["inner_radius_nm"], MM);
    assert_eq!(report["pairs"][0]["bends"][0]["outer_radius_nm"], 1_500_000);
    let arcs = view(&s).arc_tracks();
    assert_eq!(arcs.len(), 2);
    assert_eq!(arcs[0].center, arcs[1].center, "pair arcs must be concentric");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// The design check's clearance findings on the board, by message.
fn clearance_findings(session: &Session) -> Vec<String> {
    let report = view(session).check_design(crate::board::drc::Rules::default());
    report.violations.iter().filter(|violation| violation.kind == crate::board::drc::Kind::Clearance).map(|v| v.message.clone()).collect()
}

/// Two nested L-shaped tracks of different nets, the inner one 0.45 mm inside the outer one at
/// the 0.25 mm default width, so their gap is exactly the 0.2 mm clearance. The inner track ends
/// at a via on one net; the outer one, added only `with_outer`, starts at a via on the other.
/// Returns the copper layer and the outer track's segments.
fn nested_corners(session: &mut Session, with_outer: bool) -> (Uuid, Vec<Uuid>) {
    let layer = copper_layers(session)[0];
    let (_, _, [positive, negative]) = two_nets(session);
    via(session, p(-50., -30.), Some(positive));
    via(session, p(-40.45, -20.), Some(negative));
    add(session, layer, &[p(-48., -29.55), p(-40.45, -29.55), p(-40.45, -20.)]);
    let outer = if with_outer { add(session, layer, &[p(-50., -30.), p(-40., -30.), p(-40., -24.)]) } else { Vec::new() };
    (layer, outer)
}

/// A radius 1 nm larger than the one centred on the inner corner brings the outer corner's arc
/// 0.4 nm inside the clearance, which the sharp corner kept; it is refused rather than accepted
/// with a violation the design check then reports (#1870). The radius that keeps the gap exactly
/// is accepted and passes the design check.
#[test]
fn a_rounded_corner_never_lands_inside_a_clearance_the_sharp_corner_kept() {
    let mut s = routed_fixture();
    let (_, outer) = nested_corners(&mut s, true);
    let before = clearance_findings(&s);
    let snapshot = s.snapshot().unwrap();
    let message = refusal(run(&mut s, ROUND_CORNERS, json!({"tracks": outer, "radius_nm": 450_001})), "corner_clearance");
    assert!(message.contains("(-40000000, -30000000)"), "{message}");
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "nothing is rounded");
    run(&mut s, ROUND_CORNERS, json!({"tracks": outer, "radius_nm": 450_000})).unwrap();
    assert_eq!(arcs(&s).len(), 1);
    assert_eq!(clearance_findings(&s), before, "the accepted arc passes the design check");
}

/// A new route's corner radius that would land its arc 0.4 nm inside the clearance is reduced, not
/// kept, and the route passes the design check (#1870).
#[test]
fn a_new_route_corner_never_lands_inside_a_clearance_the_sharp_corner_kept() {
    let mut s = routed_fixture();
    let (layer, _) = nested_corners(&mut s, false);
    let before = clearance_findings(&s);
    let points = [p(-50., -30.), p(-40., -30.), p(-40., -24.)];
    let reply = run(&mut s, crate::ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": points, "corner_radius_nm": 450_001})).unwrap();
    let reduced = reply["reduced_corners"].as_array().unwrap();
    assert_eq!(reduced.len(), 1, "{reply}");
    assert!(reduced[0]["radius_nm"].as_i64().unwrap() <= 450_000, "{reply}");
    assert_eq!(clearance_findings(&s), before, "the rounded route passes the design check");
}

/// A differential pair whose 45-degree bends keep exactly the 0.2 mm clearance between its
/// conductors, as a pair route at that gap lays them, rounds with concentric arcs whose integer
/// ends round away from the partner, so neither the arcs nor the diagonal legs between them come
/// closer than the sharp pair did and the board still passes the design check (#1870).
#[test]
fn rounded_pair_bends_at_the_clearance_pass_the_design_check() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let (_, _, [positive, negative]) = two_nets(&s);
    run(&mut s, CREATE_PAIR, json!({"pair": new_pair_id().unwrap(), "name": "LVDS", "positive": positive, "negative": negative})).unwrap();
    via(&mut s, p(-50., -30.), Some(positive));
    via(&mut s, p(-35.45, -15.), Some(negative));
    // The inner conductor runs 0.45 mm inside on the straight legs and 636 397 nm across the
    // diagonal (x - y) inside, the nearest whole nanometre that keeps at least 0.45 mm there.
    let mut ids = add(&mut s, layer, &[p(-50., -30.), p(-40., -30.), p(-35., -25.), p(-35., -18.)]);
    ids.extend(add(&mut s, layer, &[p(-48., -29.55), p(-40.186_397, -29.55), p(-35.45, -24.813_603), p(-35.45, -15.)]));
    let before = clearance_findings(&s);
    let reply = run(&mut s, ROUND_CORNERS, json!({"tracks": ids, "radius_nm": MM})).unwrap();
    assert_eq!(reply["round_track_corners"]["pairs"][0]["bends"].as_array().unwrap().len(), 2, "{reply}");
    assert_eq!(arcs(&s).len(), 4);
    assert_eq!(clearance_findings(&s), before, "the rounded pair passes the design check");
}
