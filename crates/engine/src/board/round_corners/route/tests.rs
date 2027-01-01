//! A corner radius on a new route, through the ordinary route command on the routed fixture.

use crate::{
    ADD_TRACKS, ADD_VIA, CommandError, Session,
    board::{
        arc::ArcTrack,
        geometry::Contour,
        round_corners::{ROUND_CORNERS, route::preview},
        track::{
            Track,
            tests::{copper_layers, routed_fixture, view},
        },
    },
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use uuid::Uuid;

const MM: i64 = 1_000_000;

/// A point in millimetres, exact to the nanometre.
fn p(x_mm: f64, y_mm: f64) -> Point {
    Point { x_nm: (x_mm * MM as f64).round() as i64, y_nm: (y_mm * MM as f64).round() as i64 }
}

/// Run a revision-checked command against the session's current revision.
fn run(session: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params)
}

/// Add a route with rounded corners and return the reply.
fn rounded(session: &mut Session, points: &[Point], radius_nm: i64) -> Value {
    let layer = copper_layers(session)[0];
    run(session, ADD_TRACKS, json!({"layer": layer, "points": points, "corner_radius_nm": radius_nm})).unwrap()
}

/// The arcs the reply names, in path order.
fn arcs(session: &Session, reply: &Value) -> Vec<ArcTrack> {
    let ids: Vec<Uuid> = serde_json::from_value(reply["arc_ids"].clone()).unwrap();
    ids.iter().map(|id| view(session).arc_tracks().iter().find(|arc| arc.id == *id).unwrap().clone()).collect()
}

/// The centerline radius of an arc in whole nanometres.
fn radius(arc: &ArcTrack) -> i64 {
    (arc.radius_squared_nm2().unwrap() as f64).sqrt().round() as i64
}

/// A board with one track from (0, 0) over (10, 10) to (30, 10) mm, and its copper layer.
fn bent_track() -> (Session, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2})).unwrap();
    let layer = copper_layers(&s)[0];
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": [p(0., 0.), p(10., 10.), p(30., 10.)]})).unwrap();
    (s, layer)
}

/// Re-route the bent track from (5, 5) over (15, 5) to (20, 10) mm with every corner rounded.
fn reroute_bend(s: &mut Session, layer: Uuid, joints: bool, dry_run: bool) -> Value {
    let points = [p(5., 5.), p(15., 5.), p(20., 10.)];
    let mut params = json!({"layer": layer, "width_nm": 250_000, "points": points, "corner_radius_nm": MM, "remove_loops": true, "dry_run": dry_run});
    if joints {
        params["round_joints"] = json!(true);
    }
    run(s, ADD_TRACKS, params).unwrap()
}

/// Whether every end of a straight track or an arc on the board, except `loose` ones, meets
/// exactly one other end.
fn one_smooth_chain(session: &Session, loose: &[Point]) -> bool {
    let board = view(session);
    let mut ends: Vec<Point> = board.tracks().iter().flat_map(|track| [track.start, track.end]).collect();
    ends.extend(board.arc_tracks().iter().flat_map(|arc| [arc.start, arc.end]));
    ends.iter().all(|end| ends.iter().filter(|other| *other == end).count() == if loose.contains(end) { 1 } else { 2 })
}

/// A re-route rounds the two joints with the track it replaces a part of, in the same undo step,
/// and only when asked to.
#[test]
fn a_reroute_rounds_its_joints_with_the_old_track() {
    let (mut s, layer) = bent_track();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let reply = reroute_bend(&mut s, layer, false, false);
    assert_eq!(arcs(&s, &reply).len(), 1, "without the option the joints stay sharp");
    s.apply("edit.undo", &json!({})).unwrap();

    let revision = s.revision();
    let preview = reroute_bend(&mut s, layer, true, true);
    assert_eq!((s.revision(), preview["loop_removal"]["added_tracks"].as_array().unwrap().len()), (revision, 5));
    let history = s.undo.len();
    let reply = reroute_bend(&mut s, layer, true, false);
    assert_eq!(s.undo.len(), history + 1, "one undo step");
    assert_eq!(reply["reduced_corners"], json!([]));
    let found = arcs(&s, &reply);
    assert_eq!(found.iter().map(radius).collect::<Vec<_>>(), [MM; 3], "{reply}");
    // In path order: the first joint, the route's bend, the last joint.
    assert!(found.windows(2).all(|pair| pair[0].start.x_nm.max(pair[0].end.x_nm) < pair[1].start.x_nm.min(pair[1].end.x_nm)));
    let added: Vec<Uuid> = serde_json::from_value(reply["loop_removal"]["added_tracks"].clone()).unwrap();
    assert!(added.is_sorted() && found.iter().all(|arc| added.contains(&arc.id)));
    assert_eq!((view(&s).tracks().len(), view(&s).arc_tracks().len()), (4, 3));
    assert!(one_smooth_chain(&s, &[p(0., 0.), p(30., 10.)]));
    // The kept ends run in the direction they were drawn in.
    assert!(view(&s).tracks().iter().any(|track| track.start == p(0., 0.)) && view(&s).tracks().iter().any(|track| track.end == p(30., 10.)));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A route of one straight segment rounds the joints at both its ends, and two that do not both
/// fit on it share the length.
#[test]
fn a_single_segment_rounds_both_its_joints() {
    for (from, to, radius_nm, full) in [(5., 20., MM, true), (9., 11., 20 * MM, false)] {
        let (mut s, layer) = bent_track();
        let params = json!({"layer": layer, "width_nm": 250_000, "points": [p(from, from), p(to, 10.)], "corner_radius_nm": radius_nm, "remove_loops": true, "round_joints": true});
        let reply = run(&mut s, ADD_TRACKS, params).unwrap();
        let found = arcs(&s, &reply);
        assert_eq!(found.len(), 2, "{reply}");
        assert!(found.iter().all(|arc| if full { radius(arc) == radius_nm } else { radius(arc) < radius_nm }));
        let vertices: Vec<u64> = reply["reduced_corners"].as_array().unwrap().iter().map(|corner| corner["vertex"].as_u64().unwrap()).collect();
        assert_eq!(vertices, if full { vec![] } else { vec![0, 1] });
        // The reply names only copper that is on the board, also when the arcs use up the segment.
        let left: Vec<Uuid> = serde_json::from_value(reply["track_ids"].clone()).unwrap();
        assert!(left.iter().all(|id| view(&s).tracks().iter().any(|track| track.id == *id)), "{reply}");
        let added: Vec<Uuid> = serde_json::from_value(reply["loop_removal"]["added_tracks"].clone()).unwrap();
        assert_eq!(added.len(), left.len() + 2, "{reply}");
        assert!(one_smooth_chain(&s, &[p(0., 0.), p(30., 10.)]));
    }
}

/// A route that goes on at an angle from the loose end of a track rounds that joint, whichever
/// way the track was drawn.
#[test]
fn a_route_from_a_loose_end_rounds_the_joint() {
    for reversed in [false, true] {
        let (mut s, layer) = bent_track();
        let mut line = [p(0., 30.), p(10., 30.)];
        if reversed {
            line.reverse();
        }
        run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": line})).unwrap();
        let params = json!({"layer": layer, "width_nm": 250_000, "points": [p(10., 30.), p(15., 35.)], "corner_radius_nm": MM, "remove_loops": true, "round_joints": true});
        let reply = run(&mut s, ADD_TRACKS, params).unwrap();
        assert_eq!(arcs(&s, &reply).iter().map(radius).collect::<Vec<_>>(), [MM]);
        let kept = view(&s).tracks().iter().find(|track| track.start == p(0., 30.) || track.end == p(0., 30.)).unwrap().clone();
        assert_eq!(kept.end == p(0., 30.), reversed, "the stored direction stays");
        assert!(kept.start.x_nm.max(kept.end.x_nm) < 10 * MM);
    }
}

/// Joints on a locked track, on a wider one, at a via and at a branch stay sharp, and the option
/// needs a radius and loop removal.
#[test]
fn joints_that_something_else_holds_stay_sharp() {
    for case in ["locked", "wider", "via", "branch"] {
        let (mut s, layer) = bent_track();
        let width = if case == "wider" { 400_000 } else { 250_000 };
        run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": width, "points": [p(0., 30.), p(10., 30.)]})).unwrap();
        let track = view(&s).tracks().iter().find(|track| track.end == p(10., 30.)).unwrap().clone();
        match case {
            "locked" => {
                let board = view(&s).target.board;
                run(&mut s, crate::SET_COPPER_LOCKED, json!({"board": board, "tracks": [track.id], "locked": true})).map(drop).unwrap()
            }
            "via" => run(&mut s, ADD_VIA, json!({"at": p(10., 30.)})).map(drop).unwrap(),
            "branch" => {
                run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": [p(10., 30.), p(10., 25.)]})).map(drop).unwrap()
            }
            _ => {}
        }
        let params = json!({"layer": layer, "width_nm": 250_000, "points": [p(10., 30.), p(15., 35.)], "corner_radius_nm": MM, "remove_loops": true, "round_joints": true});
        let reply = run(&mut s, ADD_TRACKS, params).unwrap();
        assert_eq!((&reply["arc_ids"], &reply["reduced_corners"]), (&json!([]), &json!([])), "{case}");
        assert_eq!(view(&s).tracks().iter().find(|kept| kept.id == track.id), Some(&Track { locked: case == "locked", ..track }), "{case}");
    }
    let (mut s, layer) = bent_track();
    for (radius, loops) in [(Some(MM), false), (None, true)] {
        let mut params = json!({"layer": layer, "points": [p(0., 30.), p(5., 30.)], "remove_loops": loops, "round_joints": true});
        if let Some(radius) = radius {
            params["corner_radius_nm"] = json!(radius);
        }
        assert!(run(&mut s, ADD_TRACKS, params).unwrap_err().to_string().contains("round_joints needs"));
    }
}

/// Every corner becomes an arc of the requested radius in the same undo step, exactly where
/// rounding the finished route would put it.
#[test]
fn every_corner_of_a_new_route_gets_the_radius() {
    let path = [p(-60., -30.), p(-50., -30.), p(-45., -25.), p(-45., -15.)];
    let mut s = routed_fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let history = s.undo.len();
    let reply = rounded(&mut s, &path, 2 * MM);
    assert_eq!(s.undo.len(), history + 1, "one undo step");
    assert_eq!(reply["reduced_corners"], json!([]));
    assert_eq!(reply["track_ids"].as_array().unwrap().len(), 3);
    let made = arcs(&s, &reply);
    assert_eq!(made.len(), 2);

    let mut other = routed_fixture();
    let layer = copper_layers(&other)[0];
    let sharp = run(&mut other, ADD_TRACKS, json!({"layer": layer, "points": path})).unwrap();
    assert!(sharp.get("arc_ids").is_none(), "a route without a radius answers as before");
    run(&mut other, ROUND_CORNERS, json!({"tracks": sharp["track_ids"], "radius_nm": 2 * MM})).unwrap();
    let shape = |s: &Session| {
        let mut shape: Vec<_> = view(s).arc_tracks().iter().map(|arc| (arc.center, arc.start, arc.end, arc.width_nm)).collect();
        shape.sort_by_key(|(center, ..)| (center.x_nm, center.y_nm));
        shape
    };
    assert_eq!(shape(&s), shape(&other));

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Two corners on a segment too short for both share it evenly and are reported with the radius
/// they got; the segment between them goes, and the copper still runs from end to end.
#[test]
fn corners_share_a_short_segment() {
    let mut s = routed_fixture();
    let reply = rounded(&mut s, &[p(-60., -30.), p(-50., -30.), p(-50., -28.), p(-40., -28.)], 5 * MM);
    let made = arcs(&s, &reply);
    assert_eq!(made.iter().map(radius).collect::<Vec<_>>(), [MM, MM]);
    assert_eq!(
        reply["reduced_corners"],
        json!([{"vertex": 1, "at": p(-50., -30.), "radius_nm": MM}, {"vertex": 2, "at": p(-50., -28.), "radius_nm": MM}])
    );
    let tracks: Vec<Uuid> = serde_json::from_value(reply["track_ids"].clone()).unwrap();
    assert_eq!(tracks.len(), 2, "the arcs use up the segment between them");
    let copper = view(&s).copper().unwrap();
    let islands: Vec<_> = tracks.iter().chain(made.iter().map(|arc| &arc.id)).map(|id| copper.island_for(id)).collect();
    assert!(islands.iter().all(|island| island.is_some() && *island == islands[0]), "{islands:?}");
}

/// Both explicit and newly routed corners keep the short straight piece carrying a tangent branch.
#[test]
fn a_straight_remainder_preserves_a_tangent_branch_between_arcs() {
    let path = [p(-60., -30.), p(-50., -30.), p(-50., -27.999996), p(-60., -27.999996)];
    let branch = [p(-45., -28.999998), p(-49.75, -28.999998)];
    for new_route in [true, false] {
        let mut s = routed_fixture();
        let layer = copper_layers(&s)[0];
        let branch = run(&mut s, ADD_TRACKS, json!({"layer":layer,"points":branch,"width_nm":250_000})).unwrap();
        let branch_id: Uuid = serde_json::from_value(branch["track_ids"][0].clone()).unwrap();
        let mut route = json!({"layer":layer,"points":path,"width_nm":250_000});
        if new_route {
            route["corner_radius_nm"] = json!(MM);
        }
        let sharp_or_rounded = run(&mut s, ADD_TRACKS, route).unwrap();
        if !new_route {
            run(&mut s, ROUND_CORNERS, json!({"tracks":sharp_or_rounded["track_ids"],"radius_nm":MM})).unwrap();
        }
        let board = view(&s);
        assert_eq!(board.arc_tracks().len(), 2);
        let from = p(-50., -29.);
        let to = p(-50., -28.999996);
        let remainder = board.tracks().iter().find(|track| (track.start, track.end) == (from, to)).expect("four-nanometre remainder");
        let copper = board.copper().unwrap();
        let island = copper.island_for(&branch_id).unwrap();
        assert_eq!(copper.island_for(&remainder.id), Some(island));
    }
}

/// A via inside the bend makes that arc smaller, down to the clearance, and leaves the other
/// corner alone.
#[test]
fn an_obstacle_inside_the_bend_takes_a_smaller_radius() {
    let mut s = routed_fixture();
    let at = p(-51., -29.);
    run(&mut s, ADD_VIA, json!({"at": at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    let clearance = s.project().unwrap().board.rules.as_ref().map_or_else(crate::board::rules::Values::default, |rules| rules.values).clearance_nm;
    let reply = rounded(&mut s, &[p(-60., -30.), p(-50., -30.), p(-50., -15.), p(-40., -15.)], 3 * MM);
    let made = arcs(&s, &reply);
    assert_eq!(radius(&made[1]), 3 * MM);
    assert!(radius(&made[0]) < 3 * MM, "{}", radius(&made[0]));
    let via = Contour::capsule(at, at, 300_000.);
    let gap = Contour::circular(&made[0]).unwrap().gap(&via);
    assert!(gap >= clearance as f64, "{gap} nm");
    assert!(gap < clearance as f64 + 5_000., "the largest radius that fits: {gap} nm");
    assert_eq!(reply["reduced_corners"], json!([{"vertex": 1, "at": p(-50., -30.), "radius_nm": radius(&made[0])}]));
}

/// Review of #1523: copper that blocks a middle radius does not rule out a larger one. Here the
/// requested 10 mm arc hits one via and a 5 mm arc another, while an 8 mm arc passes between them.
#[test]
fn a_larger_radius_past_copper_that_blocks_a_middle_one_is_found() {
    let mut s = routed_fixture();
    let corner = p(-50., -30.);
    let vias = [p(-52.928932, -27.071068), p(-51.482929, -28.517071)];
    for at in vias {
        run(&mut s, ADD_VIA, json!({"at": at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    }
    let layer = copper_layers(&s)[0];
    let path = [p(-62., -30.), corner, p(-50., -18.)];
    let reply = run(&mut s, ADD_TRACKS, json!({"layer": layer, "points": path, "width_nm": 250_000, "corner_radius_nm": 10 * MM})).unwrap();
    let made = arcs(&s, &reply);
    assert_eq!(made.len(), 1, "{reply}");
    assert!(radius(&made[0]) > 6 * MM, "an arc beyond the blocked middle radius: {}", radius(&made[0]));
    let clearance = s.project().unwrap().board.rules.as_ref().map_or_else(crate::board::rules::Values::default, |rules| rules.values).clearance_nm;
    for at in vias {
        let gap = Contour::circular(&made[0]).unwrap().gap(&Contour::capsule(at, at, 300_000.));
        assert!(gap >= clearance as f64, "{gap} nm from the via at {at:?}");
    }
}

/// A corner stays sharp where other copper ends on it, where the width changes and where there is
/// no room for half the track width; the route is accepted all the same.
#[test]
fn a_corner_that_cannot_round_stays_sharp() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let corner = p(-50., -30.);
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "points": [p(-45., -35.), corner]})).unwrap();
    let path = [p(-60., -30.), corner, p(-50., -20.)];
    let reply = rounded(&mut s, &path, MM);
    assert_eq!(reply["arc_ids"], json!([]));
    assert_eq!(reply["reduced_corners"], json!([{"vertex": 1, "at": corner, "radius_nm": 0}]));
    assert_eq!(reply["track_ids"].as_array().unwrap().len(), 2);

    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let widths = json!({"layer": layer, "points": path, "segment_widths_nm": [250_000, 400_000], "corner_radius_nm": MM});
    let reply = run(&mut s, ADD_TRACKS, widths).unwrap();
    assert_eq!(reply["reduced_corners"], json!([{"vertex": 1, "at": corner, "radius_nm": 0}]));

    let mut s = routed_fixture();
    let reply = rounded(&mut s, &[p(-60., -30.), corner, p(-50., -29.8)], MM);
    assert_eq!((&reply["arc_ids"], reply["track_ids"].as_array().unwrap().len()), (&json!([]), 2));
}

/// A track that ends on a leg, short of the corner, keeps its joint: the arc starts after it.
#[test]
fn an_arc_stops_short_of_a_branch_on_the_leg() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "points": [p(-51., -35.), p(-51., -30.)]})).unwrap();
    let reply = rounded(&mut s, &[p(-60., -30.), p(-50., -30.), p(-50., -20.)], 4 * MM);
    let made = arcs(&s, &reply);
    assert!((990_000..=MM).contains(&radius(&made[0])), "{}", radius(&made[0]));

    // Half the track width, the smallest radius, is tried too.
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "points": [p(-50.125, -35.), p(-50.125, -30.)]})).unwrap();
    let route = json!({"layer": layer, "width_nm": 250_000, "points": [p(-60., -30.), p(-50., -30.), p(-50., -20.)], "corner_radius_nm": 4 * MM});
    let reply = run(&mut s, ADD_TRACKS, route).unwrap();
    assert_eq!(arcs(&s, &reply).iter().map(radius).collect::<Vec<_>>(), [125_000]);
}

/// A via at a layer change holds the path there, so only the corner on one layer is rounded.
#[test]
fn a_layer_change_is_not_rounded() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let points = [p(-60., -30.), p(-50., -30.), p(-50., -20.), p(-40., -20.)];
    let route = json!({"layer": layers[0], "points": points, "layer_changes": [{"at": 2, "layer": layers[1]}], "corner_radius_nm": MM});
    let reply = run(&mut s, ADD_TRACKS, route).unwrap();
    assert_eq!(arcs(&s, &reply).iter().map(radius).collect::<Vec<_>>(), [MM]);
    assert_eq!(reply["reduced_corners"], json!([]));
}

/// Shoved copper is checked against the finished arcs, so moving a track aside and rounding the
/// route go together.
#[test]
fn a_rounded_route_moves_other_tracks_aside() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let old = run(&mut s, ADD_TRACKS, json!({"layer": layer, "points": [p(-58., -28.), p(-53., -28.)]})).unwrap();
    let replacement = json!([{"track": old["track_ids"][0], "points": [p(-58., -28.), p(-55., -27.), p(-53., -28.)]}]);
    let points = [p(-60., -30.), p(-50., -30.), p(-50., -20.)];
    let route = json!({"layer": layer, "points": points, "replacements": replacement, "corner_radius_nm": 3 * MM});
    let reply = run(&mut s, ADD_TRACKS, route).unwrap();
    assert_eq!(arcs(&s, &reply).iter().map(radius).collect::<Vec<_>>(), [3 * MM]);
}

/// What is drawn before the board answers is the route that the command then adds.
#[test]
fn the_preview_draws_the_route_the_command_adds() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let path = [p(-60., -30.), p(-50., -30.), p(-50., -28.), p(-45., -23.), p(-45., -15.)];
    let segments: Vec<_> =
        path.windows(2).map(|ends| Track { id: Uuid::nil(), locked: false, layer, width_nm: 250_000, start: ends[0], end: ends[1] }).collect();
    let reply = run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": path, "corner_radius_nm": 3 * MM})).unwrap();
    let drawn = preview(&segments, 3 * MM, &[]);
    let shape =
        |arc: &ArcTrack| (arc.center, [arc.start, arc.end].map(|at| (at.x_nm, at.y_nm)).into_iter().collect::<std::collections::BTreeSet<_>>());
    assert_eq!(drawn.arcs.iter().map(|(_, arc)| shape(arc)).collect::<Vec<_>>(), arcs(&s, &reply).iter().map(shape).collect::<Vec<_>>());
    assert_eq!(drawn.arcs.iter().map(|(vertex, _)| *vertex).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(drawn.segments.iter().flatten().count(), reply["track_ids"].as_array().unwrap().len());

    let known = preview(&segments, 3 * MM, &[(1, 0), (3, MM)]);
    assert_eq!(known.arcs.iter().map(|(vertex, arc)| (*vertex, radius(arc))).skip(1).collect::<Vec<_>>(), [(3, MM)]);
    assert_eq!(known.arcs[0].0, 2, "a corner known to stay sharp has no arc");
}

/// Two visits to the same board point on different layers keep independent preview radii.
#[test]
fn a_reduced_vertex_on_one_layer_does_not_change_a_revisited_point() {
    let path = [p(0., 0.), p(5., 0.), p(5., 5.), p(5., 0.), p(10., 0.)];
    let segments: Vec<_> = path
        .windows(2)
        .enumerate()
        .map(|(index, ends)| Track {
            id: Uuid::nil(),
            locked: false,
            layer: Uuid::from_u128(if index < 2 { 1 } else { 2 }),
            width_nm: 250_000,
            start: ends[0],
            end: ends[1],
        })
        .collect();
    let drawn = preview(&segments, MM, &[(1, 0)]);
    assert_eq!(drawn.arcs.iter().map(|(vertex, _)| *vertex).collect::<Vec<_>>(), [3]);
}

/// The loop solver follows both arcs even when they consume the entire intervening segment.
#[test]
fn a_dry_run_lists_reduced_corners_and_loop_removal_protects_new_arcs() {
    let path = [p(-60., -30.), p(-50., -30.), p(-50., -28.), p(-40., -28.)];
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let revision = s.revision();
    let route = |more: Value| {
        let mut params = json!({"layer": layer, "points": path, "corner_radius_nm": 2 * MM});
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        params
    };
    let reply = run(&mut s, ADD_TRACKS, route(json!({"dry_run": true}))).unwrap();
    assert_eq!(
        reply["reduced_corners"],
        json!([{"vertex": 1, "at": p(-50., -30.), "radius_nm": MM}, {"vertex": 2, "at": p(-50., -28.), "radius_nm": MM}])
    );
    assert!(reply.get("arc_ids").is_none() && reply.get("track_ids").is_none(), "nothing was created: {reply}");
    assert_eq!(s.revision(), revision);
    let detour = [path[0], p(-60., -35.), p(-40., -35.), path[3]];
    let old = run(&mut s, ADD_TRACKS, json!({"layer": layer, "points": detour})).unwrap();
    let mut old_ids: Vec<Uuid> = serde_json::from_value(old["track_ids"].clone()).unwrap();
    old_ids.sort_unstable();
    let preview = run(&mut s, ADD_TRACKS, route(json!({"dry_run": true, "remove_loops": true}))).unwrap();
    assert_eq!(preview["loop_removal"]["removed_tracks"], json!(old_ids));
    assert_eq!(s.revision(), revision + 1);
    let applied = run(&mut s, ADD_TRACKS, route(json!({"remove_loops": true}))).unwrap();
    assert_eq!(applied["loop_removal"]["removed_tracks"], json!(old_ids));
    assert_eq!(arcs(&s, &applied).len(), 2);
    assert_eq!(s.revision(), revision + 2);
}

/// Two vias block the requested radius and the midpoint, leaving a larger clear interval between them.
#[test]
fn an_obstructed_midpoint_does_not_hide_a_larger_clear_arc() {
    let mut s = routed_fixture();
    for offset in [2.928932, 1.482929] {
        let at = p(-50. - offset, -30. + offset);
        run(&mut s, ADD_VIA, json!({"at": at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    }
    let layer = copper_layers(&s)[0];
    let points = [p(-70., -30.), p(-50., -30.), p(-50., -10.)];
    let reply = run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 250_000, "points": points, "corner_radius_nm": 10 * MM})).unwrap();
    let made = arcs(&s, &reply);
    assert_eq!(made.len(), 1);
    assert!((8 * MM..10 * MM).contains(&radius(&made[0])), "{}", radius(&made[0]));
}

/// On a board with teardrops, a corner radius on a straight route has nothing to round, so the
/// route is added as drawn; a route with a corner to round is still refused and changes nothing.
#[test]
fn a_straight_route_with_a_radius_is_added_on_a_board_with_teardrops() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED, ViaTeardrop};
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    // Teardrops need a closed Board Outline; this one encloses the fixture and the routes below.
    let edge = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let corners = [p(-100., -100.), p(100., -100.), p(100., 100.), p(-100., 100.)];
    run(&mut s, crate::ADD_DRAWING, json!({"layer": edge, "points": corners, "closed": true})).unwrap();
    run(&mut s, ADD_VIA, json!({"at": p(-60., -40.), "via_diameter_nm": 500_000, "via_drill_nm": 300_000})).unwrap();
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 100_000, "points": [p(-60., -40.), p(-59.4, -40.)]})).unwrap();
    let board = view(&s);
    let via = board.vias().iter().find(|via| via.at == p(-60., -40.)).unwrap().id;
    let track = board.tracks().iter().find(|track| track.start == p(-60., -40.)).unwrap().id;
    let intent = ViaTeardrop {
        id: Uuid::from_u128(1),
        board: board.target,
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    run(&mut s, EDIT_TEARDROPS, json!({"board": intent.board.board, "edits": {"add": [Record::from(intent)], "remove": []}})).unwrap();
    assert!(!view(&s).teardrops().is_empty());

    // Straight via teardrops ask every route for explicit copper dimensions.
    let straight =
        run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 100_000, "points": [p(-60., -35.), p(-50., -35.)], "corner_radius_nm": 2 * MM}))
            .unwrap();
    assert_eq!(straight["track_ids"].as_array().unwrap().len(), 1, "{straight}");
    // The radius report is kept: no arcs, no reduced corners.
    assert_eq!((&straight["arc_ids"], &straight["reduced_corners"]), (&json!([]), &json!([])), "{straight}");
    assert!(view(&s).arc_tracks().is_empty());

    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let bent = [p(-60., -30.), p(-50., -30.), p(-45., -25.)];
    let refused =
        run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": 100_000, "points": bent, "corner_radius_nm": 2 * MM})).unwrap_err().to_string();
    assert!(refused.contains(UNSUPPORTED), "{refused}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn a_held_corner_releases_its_share_to_the_next_bend() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let corner = p(-50., -30.);
    run(&mut s, ADD_TRACKS, json!({"layer":layer,"points":[p(-45.,-35.),corner]})).unwrap();
    let reply = rounded(&mut s, &[p(-60., -30.), corner, p(-50., -28.), p(-40., -28.)], 1_500_000);
    assert_eq!(arcs(&s, &reply).iter().map(radius).collect::<Vec<_>>(), [1_500_000]);
}

/// Reductions at identical coordinates on separate layers retain their vertex identity.
#[test]
fn checked_radii_distinguish_repeated_positions_on_different_layers() {
    let s = routed_fixture();
    let layers = copper_layers(&s);
    let path = [p(-60., -30.), p(-50., -30.), p(-50., -20.), p(-40., -20.), p(-40., -30.), p(-50., -30.), p(-50., -40.)];
    let segments: Vec<_> = path
        .windows(2)
        .enumerate()
        .map(|(i, ends)| Track {
            id: Uuid::nil(),
            locked: false,
            layer: layers[usize::from(i >= 3)],
            width_nm: 250_000,
            start: ends[0],
            end: ends[1],
        })
        .collect();
    let drawn = preview(&segments, MM, &[(1, 0)]);
    assert!(!drawn.arcs.iter().any(|(i, _)| *i == 1));
    assert!(drawn.arcs.iter().any(|(i, _)| *i == 5));
}

/// A shallow turn can clear the export chord before its tangent reaches a nearby joint.
#[test]
fn shallow_turn_fits_between_branch_and_minimum_chord() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    run(&mut s, ADD_TRACKS, json!({"layer":layer,"points":[p(-50.00225,-35.),p(-50.00225,-30.)]})).unwrap();
    let reply = run(
        &mut s,
        ADD_TRACKS,
        json!({"layer":layer,"width_nm":250_000,"points":[p(-60.,-30.),p(-50.,-30.),p(-40.,-29.9)],"corner_radius_nm":10*MM}),
    )
    .unwrap();
    assert_eq!(arcs(&s, &reply).len(), 1);
}

/// A corner limited by a tiny outside leg must not reserve any of the shared leg.
#[test]
fn a_sharp_corner_releases_its_neighbor_budget() {
    let mut s = routed_fixture();
    let reply = rounded(&mut s, &[p(-50.126, -30.), p(-50., -30.), p(-50., -28.), p(-46., -28.)], 1_500_000);
    assert_eq!(arcs(&s, &reply).iter().map(radius).collect::<Vec<_>>(), [1_500_000]);
}
