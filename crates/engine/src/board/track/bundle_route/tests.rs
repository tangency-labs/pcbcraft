//! `pcb.route_bundle` through the shared command path, on a board authored with the ordinary
//! commands: two columns of resistors whose facing pads share one net per row.
use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        drc::{Kind, Rules},
        track::tests::{copper_layers, view},
        update::INITIALIZE_BASELINE,
    },
};
use std::sync::Arc;

const MM: i64 = 1_000_000;

/// A point in whole nanometres.
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

struct Fixture {
    s: Session,
    layers: Vec<Uuid>,
    /// The right pads of the left column, top to bottom, at (5.525, 5 + row × pitch) mm.
    starts: Vec<Value>,
    /// The left pads of the right column, top to bottom, on the same nets.
    ends: Vec<Value>,
}

/// Apply one command at the current revision.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// `rows` nets between a column at x = 5 mm starting at y = 5 mm, `pitch` apart, and one at
/// `right` with the same pitch.
fn fixture(rows: usize, pitch: i64, right: Point) -> Fixture {
    fixture_between(rows, pitch, right, pitch)
}

/// [`fixture`] with `right_pitch` between the rows of the right column.
fn fixture_between(rows: usize, pitch: i64, right: Point, right_pitch: i64) -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let places: Vec<Point> = (0..rows as i64)
        .map(|row| p(5 * MM, 5 * MM + row * pitch))
        .chain((0..rows as i64).map(|row| p(right.x_nm, right.y_nm + row * right_pitch)))
        .collect();
    for index in 0..places.len() as i64 {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":index * 10 * MM,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    for ((_, component), at) in symbols.iter().zip(&places) {
        let component = format!("component-{component}");
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    let terminal = |index: usize, number: &str| json!({"symbol":symbols[index].0,"terminal":number});
    for row in 0..rows {
        apply(&mut s, CONNECT_PINS, json!({"from":terminal(row, "2"),"to":terminal(rows + row, "1")}));
    }
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    let pad = |at: &Point, number: &str| {
        let footprint = view(&s).footprints().find(|footprint| footprint.position == *at).unwrap().id;
        json!({"footprint":footprint,"pad":number})
    };
    let starts = places[..rows].iter().map(|at| pad(at, "2")).collect();
    let ends = places[rows..].iter().map(|at| pad(at, "1")).collect();
    let layers = copper_layers(&s);
    Fixture { s, layers, starts, ends }
}

/// A request from every start pad at 0.2 mm width and gap.
fn request(f: &Fixture, centerline: &[Point]) -> Value {
    json!({"layer":f.layers[0],"starts":f.starts,"centerline":centerline,"width_nm":200_000,"gap_nm":200_000})
}

/// Run the command at the current revision and return its reply or the refusal text.
fn route(s: &mut Session, mut params: Value) -> Result<Value, String> {
    params["expected_revision"] = json!(s.revision());
    s.execute(ROUTE_BUNDLE, &params).map_err(|error| error.to_string())
}

/// Run a request that must be refused, check that nothing changed, and return the reason.
fn refused(f: &mut Fixture, params: Value) -> String {
    let (before, revision) = (f.s.snapshot().unwrap(), f.s.revision());
    let error = route(&mut f.s, params).unwrap_err();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()) && f.s.revision() == revision, "{error}");
    error
}

/// Eight nets from one column of pads run together around two corners to another column, keep
/// the set gap on every parallel part and pass DRC. One Undo removes all eight, and the routed
/// board saves and reopens unchanged.
#[test]
fn eight_nets_route_around_two_corners_in_one_step() {
    let mut f = fixture(8, 1_200_000, p(30 * MM, 20 * MM));
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let centerline = [
        p(10 * MM, 9_200_000),
        p(14 * MM, 9_200_000),
        p(18 * MM, 13_200_000),
        p(18 * MM, 20_200_000),
        p(22 * MM, 24_200_000),
        p(25 * MM, 24_200_000),
    ];
    let mut params = request(&f, &centerline);
    params["ends"] = json!(f.ends);
    let mut preview = params.clone();
    preview["dry_run"] = json!(true);
    let preview = route(&mut f.s, preview).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()), "a dry run changes nothing");
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(f.s.revision(), revision + 1, "one route is one edit");
    let nets = reply["route_bundle"]["nets"].as_array().unwrap();
    assert_eq!(nets.len(), 8);
    let points = |row: &Value| serde_json::from_value::<Vec<Point>>(row["points"].clone()).unwrap();
    for (row, (net, planned)) in nets.iter().zip(preview["route_bundle"]["nets"].as_array().unwrap()).enumerate() {
        assert_eq!(net["start"], f.starts[row], "the report keeps the order of the request");
        assert_eq!(net["lane"], row, "the top pad takes the left lane of a route to the right");
        assert_eq!(net["points"], planned["points"], "the preview shows the routed tracks");
        assert_eq!(planned["track_ids"], json!([]));
    }
    let capsule = |pair: &[Point]| PadContour::capsule(pair[0], pair[1], 100_000.);
    for pair in nets.windows(2) {
        let (left, right) = (points(&pair[0]), points(&pair[1]));
        // Each track's vertices are its pad, a fan corner, the run's four bends, a fan corner and
        // its pad. The fans run straight on into the run, so nothing is added where they meet.
        assert_eq!((left.len(), right.len()), (8, 8));
        for (a, b) in left[1..7].windows(2).zip(right[1..7].windows(2)) {
            let gap = capsule(a).gap(&capsule(b));
            assert!((199_999.9..200_003.).contains(&gap), "{gap}");
        }
    }
    let report = view(&f.s).check_design(Rules::default());
    for kind in [Kind::Clearance, Kind::Short, Kind::Unconnected] {
        assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
    }
    let saved = crate::persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    assert_eq!(crate::persistence::encode_documents(crate::persistence::decode_documents(&saved).unwrap()).unwrap(), saved);
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(f.s.project().unwrap().board.tracks, before.board.tracks, "one Undo removes every track");
}

/// With a corner radius every bend of the bundle is one arc per track about the same centre, so
/// the gap holds through it. The bends beside the pads are arcs too, the reported lengths are those
/// of the copper, and one Undo removes it all.
#[test]
fn a_corner_radius_rounds_the_whole_bundle() {
    let mut f = fixture(8, 1_200_000, p(30 * MM, 20 * MM));
    let before = f.s.snapshot().unwrap();
    let centerline = [p(10 * MM, 9_200_000), p(18 * MM, 9_200_000), p(18 * MM, 24_200_000), p(25 * MM, 24_200_000)];
    let mut params = request(&f, &centerline);
    params["ends"] = json!(f.ends);
    // The nets' clearance, so nothing is left for rounding to take.
    params["corner_radius_nm"] = json!(MM);
    let reply = route(&mut f.s, params.clone()).unwrap();
    let nets = reply["route_bundle"]["nets"].as_array().unwrap();
    let arcs = |net: &Value| -> Vec<ArcTrack> {
        let ids: Vec<Uuid> = serde_json::from_value(net["arc_ids"].clone()).unwrap();
        ids.iter().map(|id| view(&f.s).arc_tracks().iter().find(|arc| arc.id == *id).unwrap().clone()).collect()
    };
    let radius = |arc: &ArcTrack| (arc.radius_squared_nm2().unwrap() as f64).sqrt();
    let contour = |arc: &ArcTrack| PadContour::from_arc(ArcGeometry::from_track(arc).unwrap());
    for pair in nets.windows(2) {
        let (left, right) = (arcs(&pair[0]), arcs(&pair[1]));
        // The route turns right and then left, so the innermost track changes sides.
        for (bend, outwards) in [(0, 1.), (1, -1.)] {
            let (a, b) = (&left[bend], &right[bend]);
            assert!(geometry::distance(a.center, b.center) < 8., "{a:?} {b:?}");
            assert!(((radius(a) - radius(b)) * outwards - 400_006.).abs() < 8., "{} {}", radius(a), radius(b));
            let gap = contour(a).gap(&contour(b));
            assert!((200_000.0..200_012.).contains(&gap), "{gap}");
        }
    }
    let innermost = [radius(&arcs(&nets[7])[0]), radius(&arcs(&nets[0])[1])];
    assert!(innermost.iter().all(|nm| (nm - MM as f64).abs() < 2.), "{innermost:?}");
    for net in nets {
        assert!(arcs(net).len() > 2, "the bends beside the pads are round as well: {net}");
        let ids: Vec<Uuid> = serde_json::from_value(net["track_ids"].clone()).unwrap();
        let straight: f64 =
            view(&f.s).tracks().iter().filter(|track| ids.contains(&track.id)).map(|track| geometry::distance(track.start, track.end)).sum();
        let round: i64 = arcs(net).iter().map(|arc| arc.length_nm().unwrap()).sum();
        let length = net["length_nm"].as_f64().unwrap();
        assert!((straight + round as f64 - length).abs() < 20., "{straight} + {round} is not {length}");
        let parts = net["parallel_nm"].as_i64().unwrap() + net["fan_in_nm"]["start"].as_i64().unwrap() + net["fan_in_nm"]["end"].as_i64().unwrap();
        assert!((parts as f64 - length).abs() < 5., "{net}");
    }
    let report = view(&f.s).check_design(Rules::default());
    for kind in [Kind::Clearance, Kind::Short, Kind::Unconnected] {
        assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
    }
    f.s.apply("edit.undo", &Value::Null).unwrap();
    let board = &f.s.project().unwrap().board;
    assert_eq!((&board.tracks, &board.arcs), (&before.board.tracks, &before.board.arcs), "one Undo removes every track and arc");

    params["corner_radius_nm"] = json!(20 * MM);
    let reason = refused(&mut f, params);
    assert!(reason.contains("the largest radius that fits there is about") && reason.contains("the track of"), "{reason}");
}

/// A bundle shifts sideways by any distance and keeps its direction, with sharp and with rounded
/// bends. A step without room for its bends is refused with the distance it needs.
#[test]
fn a_bundle_steps_sideways_and_keeps_its_direction() {
    for radius_nm in [0, MM] {
        for sideways in [100_000, 3 * MM] {
            let mut f = fixture(8, 1_200_000, p(40 * MM, 5 * MM + sideways));
            let mut params =
                request(&f, &[p(10 * MM, 9_200_000), p(14 * MM, 9_200_000), p(30 * MM, 9_200_000 + sideways), p(35 * MM, 9_200_000 + sideways)]);
            params["ends"] = json!(f.ends);
            params["sideways_steps"] = json!([{"at":1}]);
            if radius_nm > 0 {
                params["corner_radius_nm"] = json!(radius_nm);
            }
            let reply = route(&mut f.s, params.clone()).unwrap();
            for net in reply["route_bundle"]["nets"].as_array().unwrap() {
                let points: Vec<Point> = serde_json::from_value(net["points"].clone()).unwrap();
                let last = points.len() - 1;
                assert!(points[0].y_nm + sideways == points[last].y_nm, "{points:?}");
            }
            let report = view(&f.s).check_design(Rules::default());
            for kind in [Kind::Clearance, Kind::Short, Kind::Unconnected] {
                assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?} at {radius_nm} and {sideways}");
            }
            f.s.apply("edit.undo", &Value::Null).unwrap();
            params["centerline"][2]["x_nm"] = json!(14 * MM + 10_000);
            let reason = refused(&mut f, params);
            assert!(reason.contains("sideways after centerline point 1 needs"), "{reason}");
        }
    }
}

/// Starts closer together than the lanes cannot spread at the pads; the 45° legs move to the
/// bundle instead.
#[test]
fn closely_spaced_starts_spread_at_the_bundle() {
    let mut f = fixture(4, 700_000, p(30 * MM, 5 * MM));
    let mut params = request(&f, &[p(10 * MM, 6_050_000), p(20 * MM, 6_050_000)]);
    params["gap_nm"] = json!(900_000);
    let reply = route(&mut f.s, params).unwrap();
    let first: Vec<Point> = serde_json::from_value(reply["route_bundle"]["nets"][0]["points"].clone()).unwrap();
    assert_eq!(first[0].y_nm, first[1].y_nm, "the track leaves its pad straight: {first:?}");
}

/// Review of #1523: where two bends of a track's own fan use up a segment, what is left of it
/// counts towards the fan, not the coupled run. The run after the last fan corner is reported at
/// its full length.
#[test]
fn a_fan_segment_the_arcs_use_up_does_not_shorten_the_parallel_run() {
    let mut f = fixture(2, 700_000, p(30 * MM, 5 * MM));
    let mut params = request(&f, &[p(10 * MM, 5_350_000), p(27 * MM, 5_350_000)]);
    params["gap_nm"] = json!(900_000);
    params["corner_radius_nm"] = json!(MM);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params).unwrap();
    for net in reply["route_bundle"]["nets"].as_array().unwrap() {
        let points: Vec<Point> = serde_json::from_value(net["points"].clone()).unwrap();
        let run = geometry::distance(points[points.len() - 2], points[points.len() - 1]);
        assert_eq!(net["parallel_nm"].as_i64().unwrap(), run.round() as i64, "{net}");
        let parts = net["parallel_nm"].as_i64().unwrap() + net["fan_in_nm"]["start"].as_i64().unwrap();
        assert!((parts - net["length_nm"].as_i64().unwrap()).abs() <= 1, "{net}");
    }
}

/// A centerline may run from between the start pads to between the end pads. The tracks then join
/// the bundle as soon as their 45° legs allow, at both ends.
#[test]
fn a_centerline_may_start_and_end_between_the_pads() {
    for radius_nm in [None, Some(MM)] {
        let mut f = fixture(4, 1_200_000, p(30 * MM, 5 * MM));
        let mut params = request(&f, &[p(5_525_000, 6_800_000), p(29_475_000, 6_800_000)]);
        params["ends"] = json!(f.ends);
        if let Some(radius_nm) = radius_nm {
            params["corner_radius_nm"] = json!(radius_nm);
        }
        let reply = route(&mut f.s, params).unwrap();
        for net in reply["route_bundle"]["nets"].as_array().unwrap() {
            assert!(net["parallel_nm"].as_i64().unwrap() > 20 * MM, "{net}");
            assert_eq!(net["arcs"].as_array().unwrap().is_empty(), radius_nm.is_none(), "{net}");
        }
        let report = view(&f.s).check_design(Rules::default());
        for kind in [Kind::Clearance, Kind::Short, Kind::Unconnected] {
            assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
        }
    }
}

/// A bundle continues from vias and free track ends, in the lane order their places give, not
/// the order of the request.
#[test]
fn bundles_start_from_vias_and_track_ends() {
    let mut f = fixture(3, 2 * MM, p(30 * MM, 5 * MM));
    for row in 0..3 {
        let y_nm = 5 * MM + row * 2 * MM;
        apply(&mut f.s, ADD_TRACKS, json!({"layer":f.layers[0],"width_nm":200_000,"points":[p(5_525_000, y_nm), p(8 * MM, y_nm)]}));
    }
    apply(&mut f.s, ADD_VIA, json!({"at":p(8 * MM, 7 * MM),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let tracks: Vec<Track> = view(&f.s).tracks().to_vec();
    let end = |y_nm: i64| {
        let track = tracks.iter().find(|track| track.end == p(8 * MM, y_nm)).unwrap();
        json!({"track":track.id,"at":"end"})
    };
    let via = json!({"via":view(&f.s).vias()[0].id});
    let mut params = request(&f, &[p(11 * MM, 7 * MM), p(20 * MM, 7 * MM)]);
    params["starts"] = json!([end(9 * MM), via, end(5 * MM)]);
    let reply = route(&mut f.s, params.clone()).unwrap();
    let nets = reply["route_bundle"]["nets"].as_array().unwrap();
    assert_eq!(nets.iter().map(|net| net["lane"].as_u64().unwrap()).collect::<Vec<_>>(), [2, 1, 0]);
    assert_eq!(nets[1]["points"][0], json!(p(8 * MM, 7 * MM)));
    // The other side of the board has none of those tracks, but the via reaches it.
    params["layer"] = json!(f.layers[1]);
    assert!(refused(&mut f, params).contains("starts[0]: that copper is not on the route's layer"));
}

/// Requests that cannot give a clean bundle are refused with the nets or the input at fault,
/// and the board stays as it was.
#[test]
fn refuses_requests_it_cannot_route_cleanly() {
    let mut f = fixture(3, 2 * MM, p(30 * MM, 5 * MM));
    let straight = [p(9 * MM, 7 * MM), p(26 * MM, 7 * MM)];
    let with = |f: &Fixture, key: &str, value: Value| {
        let mut params = request(f, &straight);
        params[key] = value;
        params
    };
    let swapped = json!([f.ends[0], f.ends[2], f.ends[1]]);
    let params = with(&f, "ends", swapped);
    assert!(refused(&mut f, params).contains("ends[1] is on"), "an end on another net");
    let params = with(&f, "ends", json!([f.ends[0], f.ends[1]]));
    assert!(refused(&mut f, params).contains("one entry for each entry of starts"));
    let params = with(&f, "gap_nm", json!(199_999));
    let error = refused(&mut f, params);
    assert!(error.contains("gap_nm 199999 is below the 200000 nm clearance between"), "{error}");
    let params = with(&f, "gap_nm", json!(150_000));
    assert!(refused(&mut f, params).contains("below the 200000 nm clearance between"));
    let params = with(&f, "width_nm", json!(50_000));
    assert!(refused(&mut f, params).contains("minimum"));
    let params = with(&f, "starts", json!([f.starts[0], f.ends[0]]));
    assert!(refused(&mut f, params).contains("are both on"));
    let params = with(&f, "starts", json!([f.starts[0], f.starts[0]]));
    assert!(refused(&mut f, params).contains("2 to 32 different"));
    let params = with(&f, "centerline", json!([p(2 * MM, 7 * MM), p(4 * MM, 7 * MM)]));
    assert!(refused(&mut f, params).contains("lies behind that end of the centerline"));
    // Ends in the opposite order across the route would need two nets to cross.
    let rows: Vec<String> = f.ends.iter().map(|end| end["footprint"].as_str().unwrap().to_owned()).collect();
    // Through a free column first, as no part may land on another on the way.
    for x_nm in [45 * MM, 30 * MM] {
        for (row, footprint) in rows.iter().enumerate() {
            apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x_nm,"y_nm":9 * MM - row as i64 * 2 * MM,"rotation":0}));
        }
    }
    let params = with(&f, "ends", json!(f.ends));
    assert!(refused(&mut f, params).contains("would cross"));
    // A part in the way is named.
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":rows[0],"x_nm":15 * MM,"y_nm":7 * MM,"rotation":0}));
    let reference = view(&f.s).footprints().find(|footprint| footprint.id == rows[0]).unwrap().reference.to_string();
    let params = request(&f, &straight);
    assert!(refused(&mut f, params).contains(&format!("of {reference}")));
}

/// Where a track runs over another net's pad into its own end pad, the refusal names that other
/// pad, not the end pad that the same piece of track also touches.
#[test]
fn a_refusal_names_the_other_net_beside_the_tracks_own_pad() {
    let mut f = fixture(3, 2 * MM, p(30 * MM, 5 * MM));
    // The third row's end pad moves onto the 45° leg into the first one.
    let footprint = f.ends[2]["footprint"].clone();
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":28_900_000,"y_nm":5_075_000,"rotation":90}));
    let reference = view(&f.s).footprints().find(|placed| json!(placed.id) == footprint).unwrap().reference.to_string();
    let mut params = request(&f, &[p(9 * MM, 7 * MM), p(24 * MM, 7 * MM)]);
    params["starts"] = json!(f.starts[..2]);
    params["ends"] = json!(f.ends[..2]);
    let error = refused(&mut f, params);
    assert!(error.contains(&format!("pad 1 of {reference}")), "{error}");
}

/// Pads close together with a 45° leg that would cross the next pad: the tracks run straight past the
/// pads before they turn, at either end, and the board passes DRC.
#[test]
fn tracks_run_past_close_pads_before_they_turn() {
    for reversed in [false, true] {
        let mut f = fixture(4, 900_000, p(30 * MM, 5 * MM));
        let middle = 6_350_000;
        let mut params = request(&f, &[p(9 * MM, middle), p(26 * MM, middle)]);
        params["ends"] = json!(f.ends);
        if reversed {
            params["centerline"] = json!([p(26 * MM, middle), p(9 * MM, middle)]);
            (params["starts"], params["ends"]) = (json!(f.ends), json!(f.starts));
        }
        let reply = route(&mut f.s, params).unwrap();
        for net in reply["route_bundle"]["nets"].as_array().unwrap() {
            let points: Vec<Point> = serde_json::from_value(net["points"].clone()).unwrap();
            for pair in [[points[0], points[1]], [points[points.len() - 1], points[points.len() - 2]]] {
                assert_eq!(pair[0].y_nm, pair[1].y_nm, "{points:?}");
                assert!(pair[0].x_nm.abs_diff(pair[1].x_nm) >= 200_000, "{points:?}");
            }
        }
        let report = view(&f.s).check_design(Rules::default());
        for kind in [Kind::Clearance, Kind::Short] {
            assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
        }
    }
}

/// Stubs from staggered pads run closer side by side than the points the plan started from: the
/// whole tracks are checked again once the stubs are back. Pads in line keep their spacing.
#[test]
fn stubs_from_staggered_pads_are_checked_against_each_other() {
    let stub = 2 * MM;
    for (stagger, close) in [(MM, true), (0, false)] {
        // Pads 0.3 mm apart across, or 0.6 mm in line; tracks 0.2 mm wide at 0.2 mm clearance.
        let across = if close { 300_000 } else { 600_000 };
        let members = [p(0, 0), p(stagger, across)].map(|start| Member { start, end: None, width_nm: 200_000 });
        // The plan starts past the pads and turns the tracks apart at once.
        let mut tracks: Vec<Planned> = members
            .iter()
            .enumerate()
            .map(|(lane, member)| {
                let from = p(member.start.x_nm + stub, member.start.y_nm);
                let away = if lane == 0 { -MM } else { MM };
                Planned { lane, fan_in: vec![from], run: vec![from, p(from.x_nm, from.y_nm + away)], fan_out: Vec::new() }
            })
            .collect();
        assert_eq!(super::conflict(&members, &tracks, false, |_, _| 200_000), None, "the plan's own tracks clear each other");
        let result = super::restore_stubs(&members, &mut tracks, [stub, 0], |_, _| 200_000);
        assert_eq!(result.is_err(), close, "{result:?}");
        assert_eq!(tracks[1].fan_in[0], members[1].start);
    }
}

/// On a 45° line rounding can give two tracks more than the asked gap. A gap below the clearance
/// is refused all the same, and a bundle without members is refused instead of planned.
#[test]
fn the_plan_compares_the_asked_gap_and_counts_its_members() {
    let member = |start: Point| Member { start, end: None, width_nm: 200_000 };
    let line = [p(0, 0), p(10 * MM, 10 * MM)];
    let members = [member(p(141_422, -141_422)), member(p(-141_421, 141_421))];
    assert!(plan(&members, &line, 200_000, |_, _| 200_000).is_ok());
    let refusal = plan(&members, &line, 199_999, |_, _| 200_000).unwrap_err();
    assert!(matches!(refusal, Refusal::Close { clearance_nm: 200_000, .. }), "{refusal:?}");
    assert_eq!(plan(&[], &line, 200_000, |_, _| 200_000).unwrap_err(), Refusal::Count(0));
    assert_eq!(plan(&members[..1], &line, 200_000, |_, _| 200_000).unwrap_err(), Refusal::Count(1));
}

/// Moving the start inwards for the fans must not cost the bend beside it its room: where the
/// moved start would leave the first segment too short for the lanes, the drawn start is kept and
/// the fans join it sideways.
#[test]
fn moving_the_start_for_the_fans_keeps_the_room_for_a_bend() {
    let member = |start| Member { start, end: None, width_nm: 200_000 };
    let members = [member(p(0, 300_000)), member(p(0, -300_000))];
    let line = [p(0, 0), p(300_000, 0), p(300_000, 10 * MM)];
    let planned = plan(&members, &line, 200_000, |_, _| 200_000).unwrap();
    assert!(planned.iter().all(|track| track.run[0].x_nm == 0), "{planned:?}");
}

#[test]
fn a_clearance_only_candidate_cannot_narrow_the_coupled_run() {
    let member = |start| Member { start, end: None, width_nm: 200_000 };
    let members = [member(p(0, -550_000)), member(p(0, 550_000))];
    let line = [p(0, 0), p(20 * MM, 0), p(20 * MM, 10 * MM), p(4 * MM, 10 * MM), p(4 * MM, 1_550_000), p(15 * MM, 1_550_000)];
    let refused = plan(&members, &line, 900_000, |_, _| 200_000).unwrap_err();
    assert!(matches!(refused, Refusal::RunGap { gap_nm, .. } if (gap_nm - 250_000.).abs() < 1.), "{refused:?}");
    assert!(plan(&members, &line, 500_000, |_, _| 200_000).is_ok());
}

/// A pad whose copper on the layer lies beside the pad's own point is joined on that copper, not at
/// the point in empty space.
#[test]
fn a_start_joins_the_copper_on_its_own_layer() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let mut f = fixture(2, 2 * MM, p(30 * MM, 5 * MM));
    let line = [p(9 * MM, 6 * MM), p(26 * MM, 6 * MM)];
    let footprint = f.starts[0]["footprint"].as_str().unwrap().to_owned();
    let mut pad = view(&f.s).pad_properties(&footprint, "2").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: 400_000, height_nm: 400_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let land = OffsetLand { geometry, offset: p(0, -4 * MM) };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    apply(&mut f.s, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"2","properties":pad}));
    let layer = f.layers[0];
    let copper = {
        let board = view(&f.s);
        let placed = board.footprints().find(|candidate| candidate.id == footprint).unwrap();
        let pad = placed.pads.iter().find(|candidate| candidate.number == "2").unwrap();
        assert_ne!(pad.contact_on(layer), Some(pad.center), "the copper lies beside the pad's own point");
        pad.contact_on(layer).unwrap()
    };
    let params = request(&f, &line);
    route(&mut f.s, params).unwrap();
    assert!(view(&f.s).tracks().iter().any(|track| track.start == copper), "{copper:?}");
}

/// Rounded corners lay the tracks a few nanometres farther apart than asked. The asked gap is still
/// what must keep the clearance.
#[test]
fn a_radius_does_not_hide_a_gap_below_the_clearance() {
    let mut f = fixture(2, 2 * MM, p(30 * MM, 5 * MM));
    let line = [p(9 * MM, 6 * MM), p(26 * MM, 6 * MM)];
    let mut params = request(&f, &line);
    params["gap_nm"] = json!(199_999);
    params["corner_radius_nm"] = json!(MM);
    let error = refused(&mut f, params);
    assert!(error.contains("gap_nm 199999 is below the 200000 nm clearance"), "{error}");
}

/// Collapsing a tiny join between fan arcs leaves the straight parallel section unchanged.
#[test]
fn rounding_only_fans_preserves_the_parallel_length() {
    for radius in [100_000, MM] {
        let mut f = fixture(2, 700_000, p(30 * MM, 5 * MM));
        let mut params = request(&f, &[p(10 * MM, 5_350_000), p(27 * MM, 5_350_000)]);
        params["gap_nm"] = json!(900_000);
        params["corner_radius_nm"] = json!(radius);
        let reply = route(&mut f.s, params).unwrap();
        for net in reply["route_bundle"]["nets"].as_array().unwrap() {
            assert_eq!(net["parallel_nm"], 17 * MM, "{net}");
            assert_eq!(net["length_nm"], 17 * MM + net["fan_in_nm"]["start"].as_i64().unwrap());
        }
    }
}

/// A large shared bend may replace most of each adjacent fan, beyond the short run.
#[test]
fn shared_bend_borrows_from_both_fans() {
    let run = [p(0, 200_003), p(399_997, 200_003), p(399_997, 600_000)];
    let full = [p(-10 * MM, 200_003), run[1], p(399_997, 10 * MM)];
    let tracks = full
        .windows(2)
        .map(|leg| Track { id: crate::fresh_id().unwrap(), layer: Uuid::from_u128(1), locked: false, width_nm: 200_000, start: leg[0], end: leg[1] })
        .collect();
    let sharp = [lanes::Lane { tracks, shared: vec![0] }];
    for radius in [5 * MM, 100_000] {
        let rounded = lanes::round_lanes(&sharp, radius, false, |_, _| "lane".into()).unwrap();
        let lane = &rounded[0];
        let transfer = fan_consumed(&run, lane);
        let expected = (radius - 399_997).max(0) as f64;
        assert_eq!(transfer, [expected; 2]);
        let parallel = geometry::path_length(&run) + transfer.iter().sum::<f64>() - lane.shared_saved_nm;
        assert!(parallel > 0.);
        if radius == 5 * MM {
            assert_eq!(parallel.round() as i64, lane.arcs[0].length_nm().unwrap());
        }
    }
}

/// The board net membership of the pad at `address`.
fn membership(s: &Session, address: &Value) -> usize {
    let footprint = view(s).footprints().find(|footprint| footprint.id == address["footprint"]).unwrap();
    footprint.pads.into_iter().find(|pad| pad.number == address["pad"]).and_then(|pad| pad.net_membership).unwrap()
}

/// Save the nets of two rows as the differential pair `name`.
fn save_pair(f: &mut Fixture, name: &str, rows: [usize; 2]) -> Uuid {
    use crate::nets::{ClassTarget, State};
    let nets = rows.map(|row| {
        let anchor = json!({"symbol":f.s.project().unwrap().symbols[row].id(),"terminal":"2"});
        apply(&mut f.s, crate::nets::PROMOTE, json!({"anchor":anchor}));
        let wanted = membership(&f.s, &f.starts[row]);
        let (project, board) = (f.s.project().unwrap(), view(&f.s));
        let on_row = |net: Uuid| {
            let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
            matches!(crate::board::power::resolve_net_membership(project, board, &target), Ok((found, _)) if found == wanted)
        };
        project.net_registry.records.iter().find(|record| matches!(record.state, State::Active {}) && on_row(record.id)).unwrap().id
    });
    let pair = crate::nets::new_pair_id().unwrap();
    apply(&mut f.s, crate::nets::CREATE_PAIR, json!({"pair":pair,"name":name,"positive":nets[0],"negative":nets[1]}));
    pair
}

/// The edge-to-edge gaps between neighbouring lanes, left to right, on each of the last `segments`
/// segments of a route without ends.
fn run_gaps(reply: &Value, segments: usize) -> Vec<Vec<f64>> {
    let mut nets: Vec<&Value> = reply["route_bundle"]["nets"].as_array().unwrap().iter().collect();
    nets.sort_by_key(|net| net["lane"].as_u64().unwrap());
    let run = |net: &Value| {
        let points: Vec<Point> = serde_json::from_value(net["points"].clone()).unwrap();
        assert!(points.len() > segments, "{net}");
        let half = net["width_nm"].as_f64().unwrap() / 2.;
        points[points.len() - segments - 1..].windows(2).map(|leg| PadContour::capsule(leg[0], leg[1], half)).collect::<Vec<_>>()
    };
    let runs: Vec<_> = nets.into_iter().map(run).collect();
    runs.windows(2).map(|pair| pair[0].iter().zip(&pair[1]).map(|(a, b)| a.gap(b)).collect()).collect()
}

/// No clearance, short or unconnected violation between the tracks of a route.
fn assert_clean(s: &Session) {
    let report = view(s).check_design(Rules::default());
    for kind in [Kind::Clearance, Kind::Short] {
        assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
    }
}

/// Two pairs in one bundle keep their own gap and lie farther from each other, on straight runs and
/// after a 45° bend. The report names the pairs and their lanes.
#[test]
fn pairs_keep_their_gap_while_the_bundle_spreads() {
    let mut f = fixture(4, 1_200_000, p(40 * MM, 5 * MM));
    let pairs = [save_pair(&mut f, "TX", [0, 1]), save_pair(&mut f, "RX", [3, 2])];
    // The bends go right by 45° and back.
    let mut params = request(&f, &[p(10 * MM, 6_800_000), p(16 * MM, 6_800_000), p(22 * MM, 12_800_000), p(28 * MM, 12_800_000)]);
    (params["gap_nm"], params["pair_gap_nm"]) = (json!(600_000), json!(200_000));
    let reply = route(&mut f.s, params).unwrap();
    for (gaps, asked) in run_gaps(&reply, 3).iter().zip([200_000., 600_000., 200_000.]) {
        assert!(gaps.iter().all(|gap| (asked - 0.1..asked + 4.).contains(gap)), "{asked}: {gaps:?}");
    }
    let report = &reply["route_bundle"];
    assert_eq!((&report["gap_nm"], &report["pair_gap_nm"]), (&json!(600_000), &json!(200_000)));
    let row =
        |pair: Uuid, name: &str, positive: usize, negative: usize| json!({"pair":pair,"name":name,"positive_lane":positive,"negative_lane":negative});
    let coupled = report["coupled_pairs"].as_array().unwrap();
    assert_eq!(coupled.len(), 2);
    assert!(coupled.contains(&row(pairs[0], "TX", 0, 1)) && coupled.contains(&row(pairs[1], "RX", 3, 2)), "{coupled:?}");
    // The bundle of 1.6 mm, centre to centre, is centred on the centerline.
    let end = |index: usize| serde_json::from_value::<Vec<Point>>(report["nets"][index]["points"].clone()).unwrap().last().unwrap().y_nm;
    assert!((end(0) - 12_000_000).abs() <= 4 && (end(3) - 13_600_000).abs() <= 4, "{} {}", end(0), end(3));
    assert_clean(&f.s);
}

/// Rounded bends keep both gaps: neighbours turn about one centre, and each gap holds through the
/// arcs, also with a pair gap at the clearance.
#[test]
fn rounded_bends_keep_both_gaps() {
    let mut f = fixture(4, 1_200_000, p(40 * MM, 5 * MM));
    save_pair(&mut f, "TX", [0, 1]);
    save_pair(&mut f, "RX", [2, 3]);
    let mut params = request(&f, &[p(10 * MM, 6_800_000), p(18 * MM, 6_800_000), p(18 * MM, 20 * MM)]);
    (params["gap_nm"], params["pair_gap_nm"], params["corner_radius_nm"]) = (json!(600_000), json!(200_000), json!(MM));
    let reply = route(&mut f.s, params).unwrap();
    let nets = reply["route_bundle"]["nets"].as_array().unwrap();
    // The shared bend is the last arc of every track.
    let bend = |net: &Value| {
        let ids: Vec<Uuid> = serde_json::from_value(net["arc_ids"].clone()).unwrap();
        let board = view(&f.s);
        let contour =
            |id: &Uuid| PadContour::from_arc(ArcGeometry::from_track(board.arc_tracks().iter().find(|arc| arc.id == *id).unwrap()).unwrap());
        let arcs = net["arcs"].as_array().unwrap();
        let corner: Point = serde_json::from_value(net["points"].as_array().unwrap().iter().rev().nth(1).unwrap().clone()).unwrap();
        let index = arcs.iter().position(|arc| arc["corner"] == json!(corner)).unwrap();
        contour(&ids[index])
    };
    for ((pair, straight), asked) in nets.windows(2).zip(run_gaps(&reply, 2)).zip([200_000., 600_000., 200_000.]) {
        let gap = bend(&pair[0]).gap(&bend(&pair[1]));
        assert!((asked..asked + 14.).contains(&gap), "{asked}: {gap}");
        assert!(straight.iter().all(|gap| (asked..asked + 14.).contains(gap)), "{asked}: {straight:?}");
    }
    assert_clean(&f.s);
}

/// Single nets beside a pair keep the bundle's gap, also when the request lists them in another order,
/// and a bundle with ends and a sideways step closes up to the pads again.
#[test]
fn a_pair_and_single_nets_share_a_bundle() {
    let mut f = fixture(4, 1_200_000, p(40 * MM, 8 * MM));
    save_pair(&mut f, "CLK", [1, 2]);
    let mut params = request(&f, &[p(10 * MM, 6_800_000), p(14 * MM, 6_800_000), p(30 * MM, 9_800_000), p(35 * MM, 9_800_000)]);
    (params["gap_nm"], params["pair_gap_nm"]) = (json!(500_000), json!(250_000));
    params["starts"] = json!([f.starts[2], f.starts[0], f.starts[3], f.starts[1]]);
    params["sideways_steps"] = json!([{"at":1}]);
    let reply = route(&mut f.s, params.clone()).unwrap();
    for (gaps, asked) in run_gaps(&reply, 1).iter().zip([500_000., 250_000., 500_000.]) {
        assert!(gaps.iter().all(|gap| (asked - 0.1..asked + 4.).contains(gap)), "{asked}: {gaps:?}");
    }
    let coupled = &reply["route_bundle"]["coupled_pairs"];
    assert_eq!((&coupled[0]["positive_lane"], &coupled[0]["negative_lane"]), (&json!(1), &json!(2)));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    params["ends"] = json!([f.ends[2], f.ends[0], f.ends[3], f.ends[1]]);
    route(&mut f.s, params).unwrap();
    assert_clean(&f.s);
}

/// A pair whose nets have another one between them cannot keep its gap, and is refused by name. With
/// only one of its nets in the bundle it is no pair there.
#[test]
fn a_pair_must_lie_in_neighbouring_lanes() {
    let mut f = fixture(3, 1_200_000, p(40 * MM, 5 * MM));
    save_pair(&mut f, "USB_D", [0, 2]);
    let line = [p(10 * MM, 6_200_000), p(20 * MM, 6_200_000)];
    let mut params = request(&f, &line);
    params["gap_nm"] = json!(300_000);
    route(&mut f.s, params.clone()).unwrap();
    f.s.apply("edit.undo", &Value::Null).unwrap();
    params["pair_gap_nm"] = json!(200_000);
    let between = view(&f.s).net_membership_name(membership(&f.s, &f.starts[1])).unwrap();
    let error = refused(&mut f, params.clone());
    assert!(error.contains("pair USB_D") && error.contains(&format!("{between} lies between")), "{error}");
    params["starts"] = json!([f.starts[0], f.starts[1]]);
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(reply["route_bundle"]["coupled_pairs"], json!([]));
    assert!((run_gaps(&reply, 1)[0][0] - 300_000.).abs() < 1., "an ordinary track");
}

/// Each gap must keep the clearance on its own, and a refusal names the parameter at fault.
#[test]
fn each_gap_is_held_to_the_clearance() {
    let mut f = fixture(3, 1_200_000, p(40 * MM, 5 * MM));
    save_pair(&mut f, "USB_D", [0, 1]);
    let line = [p(10 * MM, 6_200_000), p(20 * MM, 6_200_000)];
    let with = |f: &Fixture, gap_nm: i64, pair_gap_nm: i64| {
        let mut params = request(f, &line);
        (params["gap_nm"], params["pair_gap_nm"]) = (json!(gap_nm), json!(pair_gap_nm));
        params
    };
    for radius_nm in [None, Some(MM)] {
        let mut params = with(&f, 300_000, 199_999);
        if let Some(radius_nm) = radius_nm {
            params["corner_radius_nm"] = json!(radius_nm);
        }
        let error = refused(&mut f, params);
        assert!(error.contains("pair_gap_nm 199999 is below the 200000 nm clearance between"), "{error}");
    }
    let params = with(&f, 150_000, 300_000);
    let error = refused(&mut f, params);
    assert!(error.contains("gap_nm 150000 is below the 200000 nm clearance") && !error.contains("pair_gap_nm"), "{error}");
    for gap_nm in [0, -1] {
        let params = with(&f, 300_000, gap_nm);
        let error = refused(&mut f, params);
        assert!(error.contains("pair_gap_nm") && error.contains("above"), "{error}");
    }
}

/// Saving a pair changes nothing for a request without `pair_gap_nm`, and the same gap for both lays
/// the tracks where one gap does.
#[test]
fn without_a_pair_gap_a_saved_pair_is_routed_as_before() {
    let mut f = fixture(4, 1_200_000, p(40 * MM, 5 * MM));
    let mut params = request(&f, &[p(10 * MM, 6_800_000), p(16 * MM, 6_800_000), p(22 * MM, 12_800_000)]);
    (params["gap_nm"], params["corner_radius_nm"], params["dry_run"]) = (json!(400_000), json!(MM), json!(true));
    let before = route(&mut f.s, params.clone()).unwrap();
    save_pair(&mut f, "USB_D", [1, 2]);
    let after = route(&mut f.s, params.clone()).unwrap();
    params["pair_gap_nm"] = json!(400_000);
    let same = route(&mut f.s, params).unwrap();
    assert_eq!(before["route_bundle"], after["route_bundle"]);
    assert_eq!((&after["route_bundle"]["pair_gap_nm"], &after["route_bundle"]["coupled_pairs"]), (&Value::Null, &json!([])));
    assert_eq!(same["route_bundle"]["nets"], before["route_bundle"]["nets"]);
}

/// The span counts each neighbour's own gap, whatever their order.
#[test]
fn the_span_adds_up_the_gaps_of_all_neighbours() {
    let pair = |members| spacing::Coupled { id: Uuid::nil(), name: "P".into(), members };
    let spacing = Spacing::with_pairs(600_000, 150_000, vec![pair([0, 1]), pair([3, 2])]);
    let widths = [200_000; 5];
    // Member 4 is leftmost, then 1, 0, 2 and 3.
    let across = [0., 1., -1., -2., 2.].map(|place| place * 1_000_000.);
    let gaps = spacing.gaps.between_neighbours(&across, &widths);
    assert_eq!(gaps, [600_000, 150_000, 600_000, 150_000]);
    assert_eq!(bundle_span_nm(&widths, &gaps, 0), 4 * 200_000 + 2 * 150_000 + 2 * 600_000);
    assert_eq!(bundle_span_nm(&widths, &gaps, MM), 4 * 200_006 + 2 * 150_000 + 2 * 600_000);
    assert_eq!((spacing.asked(2, 3), spacing.asked(1, 2)), (("pair_gap_nm", 150_000), ("gap_nm", 600_000)));
    assert!(spacing.check_order(&[4, 1, 0, 2, 3]).is_ok());
    assert_eq!(spacing.check_order(&[0, 1, 3, 4, 2]), Err(Refusal::Parted { members: [3, 2], between: 4 }));
    assert_eq!(Spacing::uniform(100).gaps.between_neighbours(&[0.; 3], &[10; 3]), [100, 100]);
}

/// Which gap lies between two neighbours: the one of a pair before the one around it, the wide one on
/// both sides of a pair when either of its tracks is chosen, and the distance of the starts where that is
/// more than the gap asked for. The other tracks keep the places they have beside a pair that closes up.
#[test]
fn gaps_between_neighbours_follow_pairs_wide_tracks_and_starts() {
    let partners = vec![None, Some(2), Some(1), None, None];
    let mut gaps = Gaps::new([200, 100, 500], partners, vec![false, true, false, false, false]);
    assert_eq!([(0, 1), (2, 1), (2, 3), (3, 4)].map(|(a, b)| gaps.kind(a, b)), [GapKind::Wide, GapKind::Pair, GapKind::Wide, GapKind::Tracks]);
    assert!(gaps.is_wide(2) && !gaps.is_wide(3));
    let (across, widths) = ([0., -1_000., -2_000., -3_000., -3_250.], [100; 5]);
    assert_eq!(gaps.between_neighbours(&across, &widths), [500, 100, 500, 200]);
    gaps.keep_starts(&across, &widths);
    // The pair closes from 1000 to 200 about its middle, 400 from either side.
    assert_eq!(gaps.between_neighbours(&across, &widths), [1_300, 100, 1_300, 200]);
    assert_eq!((gaps.start_pitch(1, 2), gaps.start_pitch(3, 4)), (None, Some(250.)));
    assert_eq!(gaps.pitch([3, 4], [100; 2], 6), 306., "rounding widens only the gap asked for");
    assert_eq!(gaps.pitch([0, 1], [100; 2], 6), 1_400.);
    // A pair with a wider gap leaves less to its neighbours, as it would from the start.
    let wider = gaps.asking([200, 300, 500], &widths);
    assert_eq!(wider.between_neighbours(&across, &widths), [1_200, 300, 1_200, 200]);
    assert_eq!(wider.asking(gaps.asked_nm, &widths), gaps);
}

/// Issue #1731: eight nets from a connector row keep the spacing of the row for most of the route, around
/// two bends, and close up before a finer-pitched row. One of them keeps a wider gap on both sides until
/// then. With sharp and with rounded bends the result passes DRC.
#[test]
fn eight_nets_keep_the_row_spacing_and_one_a_wider_gap() {
    for radius_nm in [None, Some(MM)] {
        // The finer row is centred on the last leg of the centerline.
        let mut f = fixture_between(8, 1_200_000, p(70 * MM, 26_850_000), 900_000);
        let middle = 9_200_000;
        let line = [p(5_525_000, middle), p(20 * MM, middle), p(40_800_000, middle + 20_800_000), p(69_475_000, middle + 20_800_000)];
        let mut params = request(&f, &line);
        params["ends"] = json!(f.ends);
        params["keep_start_spacing"] = json!(true);
        (params["wide_starts"], params["wide_gap_nm"]) = (json!([3]), json!(1_500_000));
        if let Some(radius_nm) = radius_nm {
            params["corner_radius_nm"] = json!(radius_nm);
        }
        let reply = route(&mut f.s, params).unwrap();
        let report = &reply["route_bundle"];
        let asked = [MM, MM, 1_500_000, 1_500_000, MM, MM, MM];
        assert_eq!(report["lane_gaps_nm"], json!(asked));
        assert_eq!((&report["keep_start_spacing"], &report["wide_starts"], &report["wide_gap_nm"]), (&json!(true), &json!([3]), &json!(1_500_000)));
        let nets = report["nets"].as_array().unwrap();
        for net in nets {
            let (parallel, length) = (net["parallel_nm"].as_f64().unwrap(), net["length_nm"].as_f64().unwrap());
            assert!(parallel > 0.85 * length, "{net}");
        }
        // Each vertex of the run lies before the last fan, whose corner and pad are the last two points.
        let run = |net: &Value| {
            let points: Vec<Point> = serde_json::from_value(net["points"].clone()).unwrap();
            let bend = points.iter().position(|at| at.x_nm > 30 * MM).unwrap();
            [PadContour::capsule(points[bend - 1], points[bend], 100_000.), PadContour::capsule(points[bend], points[bend + 1], 100_000.)]
        };
        for (pair, asked) in nets.windows(2).zip(asked) {
            for (a, b) in run(&pair[0]).iter().zip(&run(&pair[1])) {
                let gap = a.gap(b);
                assert!((asked as f64 - 0.1..asked as f64 + 10.).contains(&gap), "{asked}: {gap}");
            }
        }
        let checked = view(&f.s).check_design(Rules::default());
        for kind in [Kind::Clearance, Kind::Short, Kind::Unconnected] {
            assert_eq!(checked.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?} at {radius_nm:?}");
        }
        f.s.apply("edit.undo", &Value::Null).unwrap();
        assert!(view(&f.s).tracks().is_empty(), "one undo step");
    }
}

/// Tracks that keep the spacing of evenly spaced starts run straight on from them, also along a
/// sideways step. Starts closer together than `gap_nm` spread to it.
#[test]
fn kept_starts_run_straight_on_and_never_closer_than_the_gap() {
    for radius_nm in [None, Some(MM)] {
        let mut f = fixture(4, 1_200_000, p(60 * MM, 5 * MM));
        let mut params = request(&f, &[p(10 * MM, 6_800_000), p(14 * MM, 6_800_000), p(30 * MM, 9_800_000), p(35 * MM, 9_800_000)]);
        params["keep_start_spacing"] = json!(true);
        params["sideways_steps"] = json!([{"at":1}]);
        if let Some(radius_nm) = radius_nm {
            params["corner_radius_nm"] = json!(radius_nm);
        }
        let reply = route(&mut f.s, params.clone()).unwrap();
        for (row, net) in reply["route_bundle"]["nets"].as_array().unwrap().iter().enumerate() {
            let points: Vec<Point> = serde_json::from_value(net["points"].clone()).unwrap();
            assert_eq!(points[0].y_nm, 5 * MM + row as i64 * 1_200_000);
            assert!((points[1].y_nm - points[0].y_nm).abs() <= 20, "straight out of the pad: {points:?}");
            assert!((points[points.len() - 1].y_nm - points[0].y_nm - 3 * MM).abs() <= 20, "{points:?}");
        }
        assert_eq!(reply["route_bundle"]["lane_gaps_nm"], json!([MM, MM, MM]));
        assert_clean(&f.s);
        f.s.apply("edit.undo", &Value::Null).unwrap();
        params["gap_nm"] = json!(1_400_000);
        assert_eq!(route(&mut f.s, params).unwrap()["route_bundle"]["lane_gaps_nm"], json!([1_400_000, 1_400_000, 1_400_000]));
    }
}

/// A pair closes up to its own gap whatever its starts have, the tracks beside it keep their places, and
/// the wide gap goes around the pair when one of its nets is chosen.
#[test]
fn a_pair_keeps_its_gap_among_kept_starts_and_wide_gaps() {
    let mut f = fixture(6, 1_200_000, p(60 * MM, 5 * MM));
    save_pair(&mut f, "DQS", [2, 3]);
    let mut params = request(&f, &[p(10 * MM, 8 * MM), p(30 * MM, 8 * MM)]);
    params["pair_gap_nm"] = json!(200_000);
    params["keep_start_spacing"] = json!(true);
    let reply = route(&mut f.s, params.clone()).unwrap();
    // The pair closes from 1.2 mm to 0.4 mm between centres, 0.4 mm on each side.
    assert_eq!(reply["route_bundle"]["lane_gaps_nm"], json!([MM, 1_400_000, 200_000, 1_400_000, MM]));
    let end = |index: usize| {
        let points: Vec<Point> = serde_json::from_value(reply["route_bundle"]["nets"][index]["points"].clone()).unwrap();
        points[points.len() - 1].y_nm
    };
    assert_eq!([0, 1, 4, 5].map(end), [5 * MM, 6_200_000, 9_800_000, 11 * MM]);
    assert_clean(&f.s);
    f.s.apply("edit.undo", &Value::Null).unwrap();

    params["keep_start_spacing"] = json!(false);
    (params["wide_starts"], params["wide_gap_nm"]) = (json!([3]), json!(800_000));
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(reply["route_bundle"]["lane_gaps_nm"], json!([200_000, 800_000, 200_000, 800_000, 200_000]));
    for (gaps, asked) in run_gaps(&reply, 1).iter().zip([200_000., 800_000., 200_000., 800_000., 200_000.]) {
        assert!((asked - 0.1..asked + 4.).contains(&gaps[0]), "{asked}: {gaps:?}");
    }
    assert_clean(&f.s);
}

/// A pair at the edge of the bundle closes up about its own middle too, so the single tracks run straight
/// on from their starts, also around a bend and with rounded corners.
#[test]
fn a_pair_at_the_edge_leaves_the_other_tracks_at_their_starts() {
    for radius_nm in [None, Some(MM)] {
        let mut f = fixture(4, 1_200_000, p(60 * MM, 5 * MM));
        save_pair(&mut f, "DQS", [0, 1]);
        let mut params = request(&f, &[p(10 * MM, 6_800_000), p(30 * MM, 6_800_000), p(40 * MM, 16_800_000)]);
        params["pair_gap_nm"] = json!(200_000);
        params["keep_start_spacing"] = json!(true);
        if let Some(radius_nm) = radius_nm {
            params["corner_radius_nm"] = json!(radius_nm);
        }
        let reply = route(&mut f.s, params).unwrap();
        assert_eq!(reply["route_bundle"]["lane_gaps_nm"], json!([200_000, 1_400_000, MM]));
        // Where each track crosses the first leg of the centerline, in front of the bend.
        let level = |index: usize| {
            let points: Vec<Point> = serde_json::from_value(reply["route_bundle"]["nets"][index]["points"].clone()).unwrap();
            let pair = points.windows(2).find(|pair| pair[0].x_nm <= 20 * MM && pair[1].x_nm >= 20 * MM).unwrap();
            assert!(pair[0].y_nm.abs_diff(pair[1].y_nm) <= 1, "{pair:?}");
            pair[0].y_nm
        };
        for (index, asked) in [5_400_000, 5_800_000, 7_400_000, 8_600_000].into_iter().enumerate() {
            assert!(level(index).abs_diff(asked) <= 20, "track {index} at {radius_nm:?}: {}", level(index));
        }
        assert_clean(&f.s);
    }
}

/// Where the wider spacing has no room the request is refused with its cause, and so are a wide gap
/// below the clearance and one without its nets.
#[test]
fn wide_gaps_and_kept_starts_are_refused_without_room() {
    let mut f = fixture(4, 1_200_000, p(60 * MM, 5 * MM));
    let line = [p(10 * MM, 6_800_000), p(20 * MM, 6_800_000), p(20 * MM, 9_800_000), p(12 * MM, 9_800_000)];
    let wide = |f: &Fixture, starts: Value, gap_nm: i64| {
        let mut params = request(f, &line);
        (params["wide_starts"], params["wide_gap_nm"]) = (starts, json!(gap_nm));
        params
    };
    let params = wide(&f, json!([1]), 199_999);
    let error = refused(&mut f, params);
    assert!(error.contains("wide_gap_nm 199999 is below the 200000 nm clearance between"), "{error}");
    let params = wide(&f, json!([4]), 400_000);
    let error = refused(&mut f, params);
    assert!(error.contains("starts[4]") && error.contains("only 4 entries"), "{error}");
    for key in ["wide_starts", "wide_gap_nm"] {
        let mut params = wide(&f, json!([1]), 400_000);
        params.as_object_mut().unwrap().remove(key);
        let error = refused(&mut f, params);
        assert!(error.contains("wide_starts") && error.contains("wide_gap_nm"), "{error}");
    }
    for starts in [json!([]), json!([1, 1]), json!([-1]), json!([32])] {
        let params = wide(&f, starts, 400_000);
        assert!(refused(&mut f, params).contains("different indices"));
    }
    // The route turns back over a leg of 3 mm. The bundle is 1.2 mm across as close as it goes, and 3.6 mm at
    // the spacing of the pads.
    let mut params = request(&f, &line);
    params["dry_run"] = json!(true);
    route(&mut f.s, params.clone()).unwrap();
    params["keep_start_spacing"] = json!(true);
    let error = refused(&mut f, params);
    assert!(error.contains("too tight for 4 tracks") && error.contains("leave out keep_start_spacing"), "{error}");
}

/// Time dry runs of the largest group, with sharp and with rounded bends, between spread pads.
/// Run it alone with `--ignored --nocapture`; it prints milliseconds and asserts no time.
#[test]
#[ignore = "timing diagnostic"]
fn time_the_largest_group() {
    let mut f = fixture(MAX_NETS, 1_200_000, p(100 * MM, 25 * MM));
    let centerline = [p(30 * MM, 23_600_000), p(40 * MM, 23_600_000), p(60 * MM, 43_600_000), p(75 * MM, 43_600_000)];
    for radius_nm in [None, Some(MM)] {
        let mut params = request(&f, &centerline);
        params["ends"] = json!(f.ends);
        params["dry_run"] = json!(true);
        if let Some(radius_nm) = radius_nm {
            params["corner_radius_nm"] = json!(radius_nm);
        }
        let first = route(&mut f.s, params.clone()).unwrap();
        let mut times: Vec<f64> = (0..200)
            .map(|_| {
                let params = params.clone();
                let started = std::time::Instant::now();
                let reply = route(&mut f.s, params).unwrap();
                let took = started.elapsed().as_secs_f64() * 1e3;
                assert_eq!(reply["route_bundle"]["nets"], first["route_bundle"]["nets"]);
                took
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!("group of {MAX_NETS}, radius {radius_nm:?}: p50 {:.3} ms, p95 {:.3} ms, max {:.3} ms", times[100], times[190], times[199]);
        println!("samples {times:?}");
    }
}
