//! Straightening through the shared command, on boards built with production commands.
use super::*;
use crate::{
    board::{
        arc::{Direction, SET_ARCS},
        power::tests::command::drop_command::net_pads,
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::{decode_documents, encode_documents},
};

const MM: i64 = 1_000_000;

/// A point in whole millimetres.
fn p(x_mm: i64, y_mm: i64) -> Point {
    Point { x_nm: x_mm * MM, y_nm: y_mm * MM }
}

/// Run one command at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"))
}

/// Route a path on front copper and return its new segments in path order.
fn route(s: &mut Session, points: &[Point]) -> Vec<Uuid> {
    let before: BTreeSet<Uuid> = view(s).tracks().iter().map(|track| track.id).collect();
    let layer = copper_layers(s)[0];
    run(s, ADD_TRACKS, json!({"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":points}));
    let order = |track: &Track| points.windows(2).position(|leg| [track.start, track.end] == leg || [track.end, track.start] == leg);
    let mut added: Vec<Track> = view(s).tracks().iter().filter(|track| !before.contains(&track.id)).cloned().collect();
    added.sort_by_key(order);
    added.into_iter().map(|track| track.id).collect()
}

/// Straighten these tracks and return the report.
fn straighten(s: &mut Session, tracks: &[Uuid]) -> Value {
    run(s, STRAIGHTEN_TRACKS, json!({"tracks":tracks}))["straighten_tracks"].clone()
}

/// The ends of every segment, each in coordinate order.
fn segments(s: &Session) -> BTreeSet<[(i64, i64); 2]> {
    let ends = |track: &Track| {
        let mut ends = [(track.start.x_nm, track.start.y_nm), (track.end.x_nm, track.end.y_nm)];
        ends.sort_unstable();
        ends
    };
    view(s).tracks().iter().map(ends).collect()
}

/// Whether any two pieces of copper break the board's clearance or join two nets.
fn conflicts(s: &Session) -> bool {
    let project = s.project().unwrap();
    let query = s.clearance_query_with_rules(project.board_target().unwrap(), &json!({})).unwrap();
    query.pairs().decisions.iter().any(|decision| decision.clearance_violation || decision.conflicting_nets)
}

/// A detour around nothing becomes one straight segment that keeps a track ID. A preview gives
/// the same numbers and changes nothing, a repeat is not an edit, and one Undo restores the bytes.
#[test]
fn a_detour_becomes_one_segment_in_one_undo_step() {
    let mut s = routed_fixture();
    let tracks = route(&mut s, &[p(0, 40), p(5, 40), p(5, 46), p(12, 46), p(12, 40), p(20, 40)]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();

    let preview = run(&mut s, STRAIGHTEN_TRACKS, json!({"tracks":tracks,"dry_run":true}))["straighten_tracks"].clone();
    assert_eq!((s.revision(), &preview["changed"], &preview["dry_run"]), (revision, &json!(true), &json!(true)));
    let report = straighten(&mut s, &tracks);
    assert_eq!(s.revision(), revision + 1, "one run is one edit");
    assert_eq!(report["nets"], preview["nets"]);
    assert_eq!(report["nets"].as_array().unwrap().len(), 1);
    assert_eq!(report["nets"][0]["before"], json!({"length_nm":32 * MM,"corners":4,"segments":5}));
    assert_eq!(report["nets"][0]["after"], json!({"length_nm":20 * MM,"corners":0,"segments":1}));
    assert_eq!(report["skipped"], json!([]));
    assert_eq!(segments(&s), [[(0, 40 * MM), (20 * MM, 40 * MM)]].into());
    assert!(tracks.contains(&view(&s).tracks()[0].id), "the segment keeps one of the original IDs");
    assert_eq!(report["removed"].as_array().unwrap().len(), 4);

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let left = [view(&s).tracks()[0].id];
    let again = straighten(&mut s, &left);
    assert_eq!((&again["changed"], s.revision()), (&json!(false), revision + 1), "a repeat changes nothing");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A via of other copper under the straight line keeps a detour, which still gets shorter,
/// turns by 45° at most and keeps its clearance. A second run finds nothing more.
#[test]
fn a_shorter_path_keeps_clear_of_other_copper() {
    let mut s = routed_fixture();
    run(&mut s, crate::ADD_VIA, json!({"at":p(10, 40),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = view(&s).vias().to_vec();
    let tracks = route(&mut s, &[p(0, 40), p(6, 40), p(6, 48), p(14, 48), p(14, 40), p(24, 40)]);
    assert!(!conflicts(&s));
    let report = straighten(&mut s, &tracks);
    let length = |side: &str| report["nets"][0][side]["length_nm"].as_i64().unwrap();
    assert!(24 * MM < length("after") && length("after") < length("before"), "{report}");
    assert!(!conflicts(&s));
    assert_eq!(view(&s).vias(), via);
    for track in view(&s).tracks() {
        let (dx, dy) = ((track.end.x_nm - track.start.x_nm).abs(), (track.end.y_nm - track.start.y_nm).abs());
        assert!(dx == 0 || dy == 0 || dx == dy, "{track:?}");
    }
    let tracks: Vec<Uuid> = view(&s).tracks().iter().map(|track| track.id).collect();
    assert_eq!(straighten(&mut s, &tracks)["changed"], false);
}

/// A branch that meets a segment partway along stays connected at the same point, and the
/// route is straightened on both sides of it.
#[test]
fn a_branch_partway_along_a_segment_survives() {
    let mut s = routed_fixture();
    let tracks = route(&mut s, &[p(0, 40), p(4, 40), p(4, 44), p(16, 44), p(16, 40), p(20, 40)]);
    let branch = route(&mut s, &[p(10, 44), p(10, 50)])[0];
    let kept = view(&s).tracks().iter().find(|track| track.id == branch).unwrap().clone();
    let report = straighten(&mut s, &tracks);
    assert_eq!(report["changed"], true);
    assert_eq!(view(&s).tracks().iter().find(|track| track.id == branch), Some(&kept));
    let copper = view(&s).copper().unwrap();
    let islands: BTreeSet<usize> = view(&s).tracks().iter().map(|track| copper.tracks[&track.id]).collect();
    assert_eq!(islands.len(), 1, "every segment is still joined: {:?}", segments(&s));
    let on_route = view(&s)
        .tracks()
        .iter()
        .any(|track| track.id != branch && cross(track.start, track.end, p(10, 44)) == 0 && dot(p(10, 44), track.start, p(10, 44), track.end) <= 0.);
    assert!(on_route, "{:?}", segments(&s));
}

/// Two detours that could both take the same free corridor end up clear of each other.
#[test]
fn routes_straightened_together_keep_clear_of_each_other() {
    let mut s = routed_fixture();
    let mut tracks = route(&mut s, &[p(0, 40), p(0, 36), p(20, 36), p(20, 40)]);
    let near = |x: i64, y: i64| Point { x_nm: x * MM, y_nm: y * MM + 450_000 };
    tracks.extend(route(&mut s, &[near(1, 40), near(1, 44), near(19, 44), near(19, 40)]));
    assert!(!conflicts(&s));
    let report = straighten(&mut s, &tracks);
    assert_eq!(report["changed"], true);
    assert!(!conflicts(&s), "{:?}", segments(&s));
}

/// On the shipped example boards, where many routes move at once and make room for each other,
/// one run leaves nothing for a second and breaks no clearance.
#[test]
fn one_run_settles_whole_boards() {
    let examples: [&[u8]; 2] =
        [include_bytes!("../../../../../../examples/dual-led.pc"), include_bytes!("../../../../../../examples/sensor-node.pc")];
    for example in examples {
        let mut s = Session::default();
        s.open_snapshot(crate::persistence::decode_packed(example).unwrap().project);
        let tracks = |s: &Session| view(s).tracks().iter().map(|track| track.id).collect::<Vec<_>>();
        let all = tracks(&s);
        let first = straighten(&mut s, &all);
        assert_eq!(first["changed"], true);
        assert!(!conflicts(&s));
        let all = tracks(&s);
        let second = straighten(&mut s, &all);
        assert_eq!(second["changed"], false);
        // The second run measures the routes as the first one left them.
        let side = |report: &Value, side: &str| -> Vec<Value> {
            report["nets"].as_array().unwrap().iter().map(|net| json!([net["name"], net[side]])).collect()
        };
        assert_eq!(side(&first, "after"), side(&second, "before"));
    }
}

/// A locked segment keeps its record and is listed with the reason, while the rest of its
/// route is straightened up to it. A segment that is not selected stays too.
#[test]
fn locked_and_unselected_segments_stay() {
    let mut s = routed_fixture();
    let tracks = route(&mut s, &[p(0, 40), p(0, 44), p(6, 44), p(6, 40), p(10, 40), p(10, 44), p(16, 44), p(16, 40)]);
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"board":board,"tracks":[tracks[3]],"locked":true}));
    let record = |s: &Session, id: Uuid| view(s).tracks().iter().find(|track| track.id == id).cloned();
    let (locked, unselected) = (record(&s, tracks[3]), record(&s, tracks[5]));
    let selected: Vec<Uuid> = tracks.iter().copied().filter(|&id| id != tracks[5]).collect();
    let report = straighten(&mut s, &selected);
    assert_eq!(report["skipped"], json!([{"reason":"locked","tracks":[tracks[3]]}]));
    assert_eq!((record(&s, tracks[3]), record(&s, tracks[5])), (locked, unselected));
    assert!(segments(&s).contains(&[(0, 40 * MM), (6 * MM, 40 * MM)]), "{:?}", segments(&s));
}

/// Put the fixture's three-pad net in a class with these rules.
fn give_net_a_class(s: &mut Session, target: &Value, rules: Value) {
    run(s, crate::net_classes::CREATE, json!({"name":"Strict","rules":rules}));
    let class = s.project().unwrap().net_classes().definitions[0].id;
    run(s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
}

/// Two pads of one net joined on front copper by a route that runs 4 mm below them with a bump
/// in the middle, and the net as a command target.
fn detoured_net() -> (Session, [Point; 2], Value) {
    let mut s = routed_fixture();
    let (_, pads, target) = net_pads(&s);
    let (a, b) = (pads[0].2, pads[1].2);
    let middle = (a.x_nm + b.x_nm) / 2;
    let at = |x_nm: i64, down: i64| Point { x_nm, y_nm: a.y_nm + down * MM };
    let bump = [at(middle - MM, 4), at(middle - MM, 8), at(middle + MM, 8), at(middle + MM, 4)];
    route(&mut s, &[&[a, at(a.x_nm, 4)], bump.as_slice(), &[at(b.x_nm, 4), b]].concat());
    (s, [a, b], target)
}

/// A shortcut keeps the edge clearance of its net class, not only the board's own.
#[test]
fn a_shortcut_keeps_its_net_class_edge_clearance() {
    let (mut s, ends, target) = detoured_net();
    let low = |pick: fn(&Point) -> i64| ends.iter().map(pick).min().unwrap().div_euclid(MM) - 2;
    crate::board::drc::tests::outline_square(&mut s, low(|at| at.x_nm), low(|at| at.y_nm), 60);
    let preview = |s: &mut Session| run(s, STRAIGHTEN_TRACKS, json!({"target":target,"dry_run":true}))["straighten_tracks"]["changed"].clone();
    assert_eq!(preview(&mut s), true, "the board's own edge clearance is met");
    give_net_a_class(&mut s, &target, json!({"edge_clearance_nm":8 * MM}));
    assert_eq!(preview(&mut s), false);
}

/// A dry run is refused when applying the same change would be.
#[test]
fn a_dry_run_passes_the_checks_of_an_edit() {
    let (mut s, _, target) = detoured_net();
    give_net_a_class(&mut s, &target, json!({"min_track_width_nm":MM}));
    let revision = s.revision();
    let mut attempt = |dry_run: bool| {
        let params = json!({"target":target,"dry_run":dry_run,"expected_revision":s.revision()});
        s.execute(STRAIGHTEN_TRACKS, &params).unwrap_err().to_string()
    };
    assert_eq!(attempt(true), attempt(false));
    assert_eq!(s.revision(), revision);
}

/// A shortcut may meet other copper of its net only where the route already held a point.
#[test]
fn a_shortcut_adds_no_contact_to_its_own_net() {
    let points = vec![p(0, 40), p(0, 46), p(10, 46)];
    let route =
        Route { unit: 0, chain: Chain::default(), bounds: bounds(&points), points, fixed: vec![true, false, true], legs: Vec::new(), changed: false };
    let leg = [p(0, 40), p(4, 40)];
    assert!(joins_openly(&route, leg, [p(0, 40), p(0, 36)]), "a branch at the end of the route stays");
    assert!(!joins_openly(&route, leg, [p(4, 40), p(4, 36)]), "nothing held the new corner");
    assert!(apart(bounds(&leg), bounds(&[p(6, 40), p(6, 50)]), 1.9 * MM as f64));
    assert!(!apart(bounds(&leg), bounds(&[p(6, 40), p(6, 50)]), 2. * MM as f64));
}

/// A closed loop is left alone and named, and two segments on one line become one.
#[test]
fn loops_are_named_and_split_lines_are_joined() {
    let mut s = routed_fixture();
    let square = route(&mut s, &[p(0, 40), p(6, 40), p(6, 46), p(0, 46), p(0, 40)]);
    let report = straighten(&mut s, &square);
    let mut sorted = square.clone();
    sorted.sort_unstable();
    let mut named: Vec<Uuid> = serde_json::from_value(report["skipped"][0]["tracks"].clone()).unwrap();
    named.sort_unstable();
    assert_eq!((&report["changed"], &report["skipped"][0]["reason"], named), (&json!(false), &json!("unsupported_route"), sorted));

    let line = route(&mut s, &[p(0, 60), p(5, 60)]).into_iter().chain(route(&mut s, &[p(5, 60), p(9, 60)])).collect::<Vec<_>>();
    let report = straighten(&mut s, &line);
    assert_eq!(report["nets"][0]["before"], json!({"length_nm":9 * MM,"corners":0,"segments":2}));
    assert_eq!(report["nets"][0]["after"], json!({"length_nm":9 * MM,"corners":0,"segments":1}));
}

/// `target` takes every track of one net, reports the net's name and leaves others alone.
/// Tracks that touch a zone of their own net stay, as they can join parts of it.
#[test]
fn a_whole_net_is_addressed_by_target_and_stays_in_its_zone() {
    let mut s = routed_fixture();
    let (_, pads, target) = net_pads(&s);
    let (a, b) = (pads[0].2, pads[1].2);
    let y_nm = a.y_nm.max(b.y_nm) + 8 * MM;
    let shoulder = y_nm - 4 * MM;
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    route(&mut s, &[a, at(a.x_nm, shoulder), at(a.x_nm, y_nm), at(b.x_nm, y_nm), at(b.x_nm, shoulder), b]);
    let other = route(&mut s, &[p(0, 60), p(4, 60), p(4, 64), p(8, 64)]);
    let params = json!({"target":target,"dry_run":true});
    let report = run(&mut s, STRAIGHTEN_TRACKS, params.clone())["straighten_tracks"].clone();
    assert_eq!(report["changed"], true, "{report}");
    assert!(report["nets"][0]["name"].is_string());
    let reaches = |report: &Value| {
        let ends = report["after"].as_array().unwrap().iter().flat_map(|track| [&track["start"], &track["end"]]);
        ends.filter_map(|end| end["y_nm"].as_i64()).any(|end| end >= y_nm - MM / 2)
    };
    assert!(!reaches(&report), "nothing holds the detour yet: {report}");
    // Two diagonals over the parts in between, without a jog where the route enters a pad.
    assert_eq!(report["nets"][0]["after"]["corners"], 1, "{report}");
    assert_eq!(report["nets"][0]["after"]["segments"], 2, "{report}");
    assert!(!report["removed"].as_array().unwrap().iter().any(|id| other.iter().any(|track| id == &json!(track))));

    // The zone lies around the far part of the detour only.
    let layer = copper_layers(&s)[0];
    let (left, right, middle) = (a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm), y_nm);
    let corner = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let outline =
        [corner(left - MM, middle - MM / 2), corner(right + MM, middle - MM / 2), corner(right + MM, middle + MM), corner(left - MM, middle + MM)];
    run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":layer,"target":target,"points":outline}));
    let report = run(&mut s, STRAIGHTEN_TRACKS, json!({"target":target}))["straighten_tracks"].clone();
    assert_eq!(report["skipped"][0]["reason"], "own_zone", "{report}");
    assert_eq!(report["skipped"][0]["tracks"].as_array().unwrap().len(), 3, "the far track and the two that lead to it: {report}");
    assert!(view(&s).tracks().iter().any(|track| track.start.y_nm == y_nm && track.end.y_nm == y_nm), "{:?}", segments(&s));
}

/// A request names tracks or one net, not both, and unknown tracks are refused unchanged.
#[test]
fn the_selection_is_checked() {
    let mut s = routed_fixture();
    let tracks = route(&mut s, &[p(0, 40), p(5, 40)]);
    let (_, _, target) = net_pads(&s);
    let revision = s.revision();
    for (mut params, reason) in [
        (json!({}), "either tracks or target"),
        (json!({"tracks":tracks,"target":target}), "either tracks or target"),
        (json!({"tracks":[]}), "unique"),
        (json!({"tracks":[Uuid::from_u128(7)]}), "existing board items"),
        (json!({"tracks":tracks,"dry_run":"yes"}), "dry_run"),
    ] {
        params["expected_revision"] = json!(revision);
        let error = s.execute(STRAIGHTEN_TRACKS, &params).unwrap_err().to_string();
        assert!(error.contains(reason), "{params}: {error}");
    }
    assert_eq!(s.revision(), revision);
}

/// Route a path like [`route`], in another width.
fn route_wide(s: &mut Session, points: &[Point]) -> Vec<Uuid> {
    let tracks = route(s, points);
    run(s, SET_TRACK_WIDTH, json!({"tracks":tracks,"width_nm":2 * DEFAULT_WIDTH_NM}));
    tracks
}

/// Two routes without a net that meet at their ends both get straight in one run, in either
/// order: the contact they had may stay when the other route has changed as well.
#[test]
fn routes_without_a_net_keep_their_join() {
    let mut s = routed_fixture();
    let mut tracks = route(&mut s, &[p(-10, 50), p(-10, 60), p(0, 60)]);
    tracks.extend(route_wide(&mut s, &[p(0, 60), p(10, 60), p(10, 70)]));
    let report = straighten(&mut s, &tracks);
    assert_eq!(report["nets"][0]["after"]["segments"], 2, "{report}");
    assert_eq!(segments(&s), [[(-10 * MM, 50 * MM), (0, 60 * MM)], [(0, 60 * MM), (10 * MM, 70 * MM)]].into());
}

/// A shortcut may not trade one sharp turn for another at a corner it starts from.
#[test]
fn a_shortcut_makes_no_sharp_turn_where_it_meets_the_route() {
    let mut s = routed_fixture();
    let tracks = route(&mut s, &[p(0, 40), p(10, 40), p(10, 50), p(5, 45)]);
    let before = segments(&s);
    let report = straighten(&mut s, &tracks[1..]);
    assert_eq!((&report["changed"], segments(&s)), (&json!(false), before), "{report}");
}

/// A track of another net around the end of a zone stays there when a shortcut through the zone
/// would separate the vias it joins. With a second connection the shortcut is made.
#[test]
fn a_shortcut_divides_no_zone_that_joins_other_copper() {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let (_, _, target) = net_pads(&s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    for x in [0, 20] {
        run(&mut s, crate::ADD_VIA, json!({"at":p(x, 40),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    }
    let vias: Vec<Uuid> = view(&s).vias().iter().map(|via| via.id).collect();
    run(&mut s, crate::SET_VIA_NET, json!({"vias":vias,"target":target}));
    let outline = [p(-2, 38), p(22, 38), p(22, 42), p(-2, 42)];
    run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":front,"target":target,"points":outline}));
    let tracks = route(&mut s, &[p(10, 34), p(26, 34), p(26, 46), p(10, 46)]);
    let before = segments(&s);
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));

    let report = straighten(&mut s, &tracks);
    assert_eq!((&report["changed"], segments(&s)), (&json!(false), before), "{report}");
    assert_eq!(report["skipped"][0]["reason"], "divides_zone", "{report}");
    assert_eq!(report["skipped"][0]["tracks"].as_array().unwrap().len(), tracks.len(), "{report}");

    run(&mut s, ADD_TRACKS, json!({"layer":back,"width_nm":DEFAULT_WIDTH_NM,"points":[p(0, 40), p(20, 40)]}));
    let report = straighten(&mut s, &tracks);
    assert_eq!((&report["changed"], &report["skipped"]), (&json!(true), &json!([])), "{report}");
    assert!(segments(&s).contains(&[(10 * MM, 34 * MM), (10 * MM, 46 * MM)]));
    assert!(joined(&s));
}

/// Finish a planning job as the browser does, with `answer` as the worker. Returns the number of
/// fills it asked for and its report.
fn plan_with_worker(mut job: crate::board::track::preparation::CopperEditJob, answer: &dyn Fn(&str) -> String) -> Result<(usize, Value), String> {
    let mut requests = 0;
    while !job.step(64) {
        if let Some(request) = job.next_browser_fill_request() {
            requests += 1;
            job.accept_browser_fill(&answer(&request))?;
        }
    }
    Ok((requests, job.take_result().unwrap().unwrap().report().unwrap().clone()))
}

/// In the browser a worker fills the zones in the middle of planning, and the plan is the same as
/// when they are filled in place, also when a removed track holds a board-local net. A board too
/// large for the worker is filled in place.
#[test]
fn a_worker_fills_the_zones_during_planning() {
    use crate::board::fill::worker::{TEST_REQUEST_LIMIT, execute};
    let mut s = routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let (_, _, target) = net_pads(&s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    for x in [0, 20] {
        run(&mut s, crate::ADD_VIA, json!({"at":p(x, 40),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    }
    let outline = [p(-2, 38), p(22, 38), p(22, 42), p(-2, 42)];
    run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":front,"target":target,"points":outline}));
    let tracks = route(&mut s, &[p(10, 34), p(26, 34), p(26, 46), p(10, 46)]);
    assign_local_nets(&mut s, &[(1, "LOCAL", &tracks[1..2])]);
    let worker = |request: &str| execute(request);
    for shortened in [false, true] {
        if shortened {
            // Joined elsewhere too, the vias no longer need the zone in one piece.
            run(&mut s, ADD_TRACKS, json!({"layer":back,"width_nm":DEFAULT_WIDTH_NM,"points":[p(0, 40), p(20, 40)]}));
        }
        let params = json!({"tracks":tracks,"dry_run":true,"expected_revision":s.revision()});
        let prepare = || s.prepare_copper_edit(STRAIGHTEN_TRACKS, &params).unwrap();
        let browser = || {
            let mut job = prepare();
            assert!(job.browser_fill_request().is_none(), "no fill is needed before planning");
            job
        };
        // A host that serves no fills is asked for none.
        let (requests, expected) = plan_with_worker(prepare(), &worker).unwrap();
        assert_eq!((requests, &expected["straighten_tracks"]["changed"]), (0, &json!(shortened)), "{expected}");

        let longest = std::cell::Cell::new(0);
        let measured = |request: &str| {
            longest.set(longest.get().max(request.len()));
            execute(request)
        };
        // One fill of the board and one with the shorter route.
        assert_eq!(plan_with_worker(browser(), &measured).unwrap(), (2, expected.clone()));
        assert!(view(&s).filled_zones().is_none());
        assert!(plan_with_worker(browser(), &|_| "{}".to_owned()).is_err());

        // The longest request fits its exact size; one byte less, or almost nothing, and the board is
        // filled in place.
        for (limit, sent) in [(longest.get(), 2..=2), (longest.get() - 1, 0..=1), (1, 0..=0)] {
            TEST_REQUEST_LIMIT.set(limit);
            let planned = plan_with_worker(browser(), &worker);
            TEST_REQUEST_LIMIT.set(usize::MAX);
            let (requests, report) = planned.unwrap();
            assert!(sent.contains(&requests), "{requests} requests of at most {limit} bytes");
            assert_eq!(report, expected, "a limit of {limit} bytes");
        }
    }
}

/// A route that holds back a zone stays when that zone would grow and separate the vias that a zone
/// of lower priority joins, although the shorter path reaches neither zone.
#[test]
fn a_route_that_holds_back_a_zone_stays() {
    use crate::board::zones::{Connection, Options};
    let mut s = routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let (membership, _, target) = net_pads(&s);
    let front = copper_layers(&s)[0];
    let pad = view(&s)
        .footprints()
        .find_map(|placed| {
            let pad = placed.pads.iter().find(|pad| pad.net_membership.is_some_and(|net| net != membership))?;
            Some(format!("{}:{}", placed.id, pad.number))
        })
        .unwrap();
    let foreign = json!(view(&s).net_class_target_for_copper(&pad).unwrap().unwrap());
    for at in [p(0, 42), p(0, 62)] {
        run(&mut s, crate::ADD_VIA, json!({"at":at,"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    }
    let vias: Vec<Uuid> = view(&s).vias().iter().map(|via| via.id).collect();
    run(&mut s, crate::ADD_VIA, json!({"at":p(25, 52),"target":foreign,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let options = |priority| Options { priority, connection: Connection::Solid, remove_unconnected_islands: true, ..Options::default() };
    for (target, priority, [x0, y0, x1, y1]) in [(&target, 0, [-2, 40, 2, 64]), (&foreign, 1, [-4, 50, 30, 54])] {
        let points = [p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)];
        run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":front,"target":target,"points":points,"options":options(priority)}));
    }
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(!joined(&s), "the zone of higher priority crosses the other");
    let tracks = route(&mut s, &[p(10, 70), p(10, 44), p(35, 44), p(35, 70)]);
    assert!(joined(&s), "the route cuts off the part over the other zone, and that part is removed");

    let before = segments(&s);
    let report = straighten(&mut s, &tracks);
    assert_eq!((&report["changed"], segments(&s)), (&json!(false), before), "{report}");
    assert_eq!(report["skipped"][0]["reason"], "divides_zone", "{report}");
}

/// While a schematic change to a net waits for Update PCB, its zone still protects the copper
/// the board has for it, whether the tracks are selected or the net is the `target`.
#[test]
fn a_net_waiting_for_update_stays_protected() {
    let mut s = routed_fixture();
    let (membership, pads, target) = net_pads(&s);
    let (a, b) = (pads[0].2, pads[1].2);
    let y_nm = a.y_nm.max(b.y_nm) + 8 * MM;
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let tracks = route(&mut s, &[a, at(a.x_nm, y_nm), at(b.x_nm, y_nm), b]);
    let (left, right) = (a.x_nm.min(b.x_nm) - MM, a.x_nm.max(b.x_nm) + MM);
    let outline = [at(left, y_nm - MM / 2), at(right, y_nm - MM / 2), at(right, y_nm + MM), at(left, y_nm + MM)];
    let layer = copper_layers(&s)[0];
    run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":layer,"target":target,"points":outline}));
    let wire = s.project().unwrap().wires()[0].id();
    run(&mut s, crate::DELETE_WIRE, json!({"wire":wire}));
    assert_eq!(view(&s).net_counterparts().board_to_schematic(membership), crate::board::view::NetCounterpart::PendingUpdate);

    let before = segments(&s);
    let report = straighten(&mut s, &tracks);
    assert_eq!((&report["changed"], segments(&s)), (&json!(false), before), "{report}");
    assert_eq!(report["skipped"][0]["reason"], "own_zone", "{report}");
    let by_net = run(&mut s, STRAIGHTEN_TRACKS, json!({"target":target,"dry_run":true}))["straighten_tracks"].clone();
    let reasons: Vec<&Value> = by_net["skipped"].as_array().unwrap().iter().map(|skip| &skip["reason"]).collect();
    assert!(reasons.contains(&&json!("own_zone")), "{by_net}");
    let net: Uuid = serde_json::from_value(target["net"].clone()).unwrap();
    let project = s.project().unwrap();
    assert_eq!(Accepted::new(project).unwrap().of(project, view(&s), net), [membership]);
}

/// Assign board-local nets to tracks: each entry is a net ID, its name and its tracks.
fn assign_local_nets(s: &mut Session, nets: &[(u32, &str, &[Uuid])]) {
    use crate::board::local_nets::{LocalNets, Row};
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let mut rows = Vec::new();
    for &(id, name, tracks) in nets {
        rows.push(Row::Net { id, name: name.into() });
        rows.extend(tracks.iter().map(|&object| Row::Copper { object, net: id }));
    }
    board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
    s.open_snapshot(Arc::new(project));
}

/// When only a removed segment holds a route's board-local net, the straight replacement takes
/// that net, so the copper keeps its authored assignment.
#[test]
fn a_removed_segment_passes_on_its_board_local_net() {
    let mut s = routed_fixture();
    let tracks = route(&mut s, &[p(0, 40), p(5, 40), p(5, 46), p(12, 46), p(12, 40), p(20, 40)]);
    assign_local_nets(&mut s, &[(1, "LOCAL", &tracks[2..3])]);
    let report = straighten(&mut s, &tracks);
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(report["nets"][0]["name"], "LOCAL", "{report}");
    let left = view(&s).tracks().to_vec();
    assert_eq!(left.len(), 1);
    assert!(s.project().unwrap().board.local_nets.copper(left[0].id).is_some(), "the replacement keeps the net");
}

/// Two board-local nets with one name are listed apart, each with its own totals.
#[test]
fn nets_of_one_name_are_totalled_apart() {
    let mut s = routed_fixture();
    let first = route(&mut s, &[p(0, 40), p(5, 40), p(5, 46), p(12, 46), p(12, 40), p(20, 40)]);
    let second = route(&mut s, &[p(0, 60), p(5, 60), p(5, 66), p(12, 66), p(12, 60), p(20, 60)]);
    assign_local_nets(&mut s, &[(1, "SAME", &first[..]), (2, "SAME", &second[..])]);
    let tracks: Vec<Uuid> = first.iter().chain(&second).copied().collect();
    let report = straighten(&mut s, &tracks);
    let nets = report["nets"].as_array().unwrap();
    assert_eq!(nets.len(), 2, "{report}");
    assert!(nets.iter().all(|net| net["name"] == "SAME" && net["after"]["segments"] == 1), "{report}");
}

/// A route holding back a higher-priority pour through a persistent zone-net class minimum or a
/// class-pair rule stays even when that zone net has no projected PCB membership.
#[test]
fn a_route_holding_back_an_unprojected_zone_stays() {
    use crate::board::zones::{Connection, Options};
    use crate::{CONNECT_PINS, PLACE_RESISTOR, net_classes, nets::SET_CLASSES};
    for use_pair_rule in [false, true] {
        let mut s = routed_fixture();
        crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
        let (membership, _, target) = net_pads(&s);
        let front = copper_layers(&s)[0];
        let before_symbols: BTreeSet<String> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id().to_owned()).collect();
        for x_nm in [100 * MM, 130 * MM] {
            run(&mut s, PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":50 * MM}));
        }
        let added_symbols: Vec<String> =
            s.project().unwrap().symbols.iter().map(|symbol| symbol.id().to_owned()).filter(|id| !before_symbols.contains(id)).collect();
        assert_eq!(added_symbols.len(), 2);
        let anchors = |s: &Session| -> Vec<Value> {
            s.project().unwrap().inspect_net_registry().unwrap()["nets"].as_array().unwrap().iter().map(|net| net["anchor"].clone()).collect()
        };
        let before_anchors: BTreeSet<String> = anchors(&s).into_iter().map(|anchor| anchor.to_string()).collect();
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":added_symbols[0],"terminal":"1"},"to":{"symbol":added_symbols[1],"terminal":"1"}}));
        let high_anchor = anchors(&s).into_iter().find(|anchor| !before_anchors.contains(&anchor.to_string())).expect("new schematic net");
        let high_derived = json!({"kind":"derived","anchor":high_anchor});

        for at in [p(0, 42), p(0, 62)] {
            run(&mut s, crate::ADD_VIA, json!({"at":at,"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
        }
        let vias: Vec<Uuid> = view(&s).vias().iter().map(|via| via.id).collect();
        let low_options = Options { priority: 0, connection: Connection::Solid, remove_unconnected_islands: true, ..Options::default() };
        let high_options = Options { priority: 1, connection: Connection::Solid, remove_unconnected_islands: false, ..Options::default() };
        for (zone_target, options, [x0, y0, x1, y1]) in [(&target, low_options, [-1, 40, 1, 64]), (&high_derived, high_options, [-2, 50, 2, 52])] {
            let points = [p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)];
            run(&mut s, crate::board::zones::ADD_ZONE, json!({"layer":front,"target":zone_target,"points":points,"options":options}));
        }
        let high_net = view(&s).zones().iter().find(|zone| zone.options.priority == 1).unwrap().net;
        let project = s.project().unwrap();
        assert_eq!(project.zone_net_state(high_net), "active");
        let high_target = json!(ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: high_net });

        let class_id = |s: &Session, name: &str| s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == name).unwrap().id;
        if use_pair_rule {
            let foreign_pad = view(&s)
                .footprints()
                .find_map(|placed| {
                    let pad = placed.pads.iter().find(|pad| pad.net_membership.is_some_and(|net| net != membership))?;
                    Some(format!("{}:{}", placed.id, pad.number))
                })
                .unwrap();
            let foreign = json!(view(&s).net_class_target_for_copper(&foreign_pad).unwrap().unwrap());
            run(&mut s, crate::ADD_VIA, json!({"at":p(14, 44),"target":foreign,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
            run(&mut s, net_classes::CREATE, json!({"name":"Track","rules":{"clearance_nm":200_000}}));
            let track_class = class_id(&s, "Track");
            run(&mut s, net_classes::CREATE, json!({"name":"High","rules":{},"clearance_to":{(track_class.to_string()):6 * MM}}));
            let high_class = class_id(&s, "High");
            run(&mut s, SET_CLASSES, json!({"target":foreign,"classes":[track_class]}));
            run(&mut s, SET_CLASSES, json!({"target":high_target,"classes":[high_class]}));
        } else {
            run(&mut s, net_classes::CREATE, json!({"name":"High","rules":{"clearance_nm":6 * MM}}));
            let high_class = class_id(&s, "High");
            run(&mut s, SET_CLASSES, json!({"target":high_target,"classes":[high_class]}));
        }
        let query = s.clearance_query_with_rules(view(&s).target, &json!({})).unwrap();
        let accepted_high = Accepted::new(s.project().unwrap()).unwrap().of(s.project().unwrap(), view(&s), high_net);
        assert!(query.membership_classes(&accepted_high).is_empty(), "zone net has no projected PCB class membership");
        assert_eq!(query.membership_clearance(&[], &accepted_high), 200_000);

        let joined = |s: &Session| {
            let fill = crate::board::fill::compute(view(s)).unwrap();
            fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
        };
        assert!(!joined(&s), "the higher-priority zone severs the lower-priority one without the track (pair={use_pair_rule})");
        let tracks = route(&mut s, &[p(14, 44), p(4, 44), p(4, 58), p(14, 58)]);
        assert!(joined(&s), "the track leg holds back the higher-priority zone from 2 mm outside its outline (pair={use_pair_rule})");

        let before = segments(&s);
        let report = straighten(&mut s, &tracks);
        assert_eq!((&report["changed"], segments(&s)), (&json!(false), before), "{report}");
        assert_eq!(report["skipped"][0]["reason"], "divides_zone", "{report}");
        assert!(joined(&s), "refill still joins the lower-priority vias (pair={use_pair_rule})");
    }
}

/// A quarter circle on front copper around `center`, straight below its start. It leaves
/// (20, 40) mm to the right and turns down to `end`.
fn quarter_arc(s: &mut Session, center: Point, end: Point) -> ArcTrack {
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa1),
        layer: copper_layers(s)[0],
        width_nm: DEFAULT_WIDTH_NM,
        center,
        start: p(20, 40),
        end,
        direction: Direction::Clockwise,
    };
    let board = view(s).target.board;
    run(s, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    arc
}

/// Whether every straight track is in the copper island of the circular track.
fn joined_to_arc(s: &Session, arc: &ArcTrack) -> bool {
    let copper = view(s).copper().unwrap();
    view(s).tracks().iter().all(|track| copper.tracks[&track.id] == copper.arcs[&arc.id])
}

/// A route that ends on the end of a circular track loses its detour like one that ends on a
/// straight track: the new segment ends on the same point, the arc stays as it is, and a second
/// run finds nothing more.
#[test]
fn a_detour_that_ends_on_a_circular_track_keeps_that_contact() {
    for (points, straight) in [
        (vec![p(14, 34), p(20, 34), p(20, 40)], [(14 * MM, 34 * MM), (20 * MM, 40 * MM)]),
        (vec![p(0, 40), p(0, 46), p(20, 46), p(20, 40)], [(0, 40 * MM), (20 * MM, 40 * MM)]),
    ] {
        let mut s = routed_fixture();
        let tracks = route(&mut s, &points);
        let arc = quarter_arc(&mut s, p(20, 45), p(25, 45));
        assert!(joined_to_arc(&s, &arc));
        let clear = conflicts(&s);
        let report = straighten(&mut s, &tracks);
        assert_eq!((&report["changed"], &report["skipped"]), (&json!(true), &json!([])), "{report}");
        assert_eq!(segments(&s), [straight].into(), "{report}");
        assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc));
        assert!(joined_to_arc(&s, &arc));
        assert_eq!(conflicts(&s), clear);
        let left = [view(&s).tracks()[0].id];
        assert_eq!(straighten(&mut s, &left)["changed"], false);
    }
}

/// A shortcut may meet a circular track only on the end that the route already held, and only
/// when it leaves that end openly and meets the arc nowhere else. Each of these routes has one
/// shorter path, which would make a contact that was not there, so the route stays as it is.
#[test]
fn a_shortcut_adds_no_contact_to_a_circular_track() {
    // The point of the arc's centerline halfway along, to the nanometre.
    let halfway = Point { x_nm: 23_535_534, y_nm: 41_464_466 };
    let from = |at: Point, x_nm: i64, y_nm: i64| Point { x_nm: at.x_nm + x_nm, y_nm: at.y_nm + y_nm };
    let wide = (p(20, 45), p(25, 45));
    // An arc smaller than its own width: a track along its start covers it from end to end.
    let tight = (from(p(20, 40), 0, MM / 10), from(p(20, 40), MM / 10, MM / 10));
    // An arc narrower than a track: a track straight down from its start passes its other end.
    let small = (from(p(20, 40), 0, MM / 5), from(p(20, 40), MM / 5, MM / 5));
    for (why, points, (center, end)) in [
        ("the straight line would run along the start of the arc", vec![p(20, 40), p(24, 36), p(28, 40)], wide),
        ("the straight line would cover the whole arc", vec![p(20, 40), p(24, 36), p(28, 40)], tight),
        ("the diagonal would cross the other end of the arc", vec![p(20, 40), p(20, 50), p(30, 50)], wide),
        ("the straight line would touch the other end of a small arc", vec![p(20, 40), p(17, 43), p(20, 46)], small),
        ("a contact partway along the arc has no end to hold it", vec![halfway, from(halfway, 0, -3 * MM), from(halfway, 6 * MM, -3 * MM)], wide),
    ] {
        let mut s = routed_fixture();
        let tracks = route(&mut s, &points);
        let arc = quarter_arc(&mut s, center, end);
        assert!(joined_to_arc(&s, &arc), "{why}");
        let before = (segments(&s), encode_documents(s.snapshot().unwrap()).unwrap());
        let report = straighten(&mut s, &tracks);
        assert_eq!(report["changed"], false, "{why}: {report}");
        assert_eq!((segments(&s), encode_documents(s.snapshot().unwrap()).unwrap()), before, "{why}");
    }
}
