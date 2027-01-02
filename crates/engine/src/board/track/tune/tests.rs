use super::*;
use crate::board::{
    power::tests::command::drop_command::net_pads,
    route_length::MEASURE_ROUTES,
    track::tests::{copper_layers, route, routed_fixture, view},
};
use crate::persistence::encode_documents;

/// A detour on the fixture's three-pad net from its leftmost pad, 2 mm below the pads, to its
/// middle pad. Returns the session, the net target, the two pad addresses, the long horizontal
/// segment's ID and the side its bumps can use without turning toward the pads.
fn tunable() -> (Session, Value, Value, Value, Uuid, &'static str) {
    let mut s = routed_fixture();
    let (_, pads, target) = net_pads(&s);
    let ((_, from, a), (_, to, b)) = (pads[0].clone(), pads[1].clone());
    let y_nm = a.y_nm.max(b.y_nm) + 2_000_000;
    let (low_a, low_b) = (Point { x_nm: a.x_nm, y_nm }, Point { x_nm: b.x_nm, y_nm });
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[a, low_a, low_b, b]).unwrap();
    let middle = view(&s).tracks().iter().find(|t| (t.start, t.end) == (low_a, low_b)).unwrap().id;
    // Walking toward +x, the right side is +y, away from the pads.
    let away = if low_a.x_nm < low_b.x_nm { "right" } else { "left" };
    (s, target, from, to, middle, away)
}

/// Run the command at the current revision and return its reply or the refusal text.
fn tune(s: &mut Session, mut params: Value) -> Result<Value, String> {
    params["expected_revision"] = json!(s.revision());
    s.execute(TUNE_TRACK_LENGTH, &params).map_err(|error| error.to_string())
}

/// The routed length `pcb.measure_routes` reports for the net, or between two pads.
fn measured(s: &mut Session, target: &Value, ends: Option<(&Value, &Value)>) -> i64 {
    let mut params = json!({"target": target});
    if let Some((from, to)) = ends {
        (params["from"], params["to"]) = (from.clone(), to.clone());
    }
    let reply = s.execute(MEASURE_ROUTES, &params).unwrap();
    let report = &reply["route_length"];
    if ends.is_some() { report["path"]["length_nm"].as_i64().unwrap() } else { report["totals"]["length_nm"].as_i64().unwrap() }
}

/// Adding a set length replaces the segment by a meander in one undo step: the net measures
/// longer by the request within 1 µm, the reply reports the plan and a zero error, and one
/// Undo restores the original bytes.
#[test]
fn adding_a_length_is_one_undo_step_and_measures_exact() {
    let (mut s, target, _, _, middle, away) = tunable();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let length = measured(&mut s, &target, None);
    let revision = s.revision();
    let reply = tune(&mut s, json!({"track":middle,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,"side":away})).unwrap();
    assert_eq!(s.revision(), revision + 1, "one tuning is one edit");
    let report = &reply["tune_track_length"];
    assert_eq!(report["requested_added_nm"], 3_000_000);
    assert!(report["error_nm"].as_i64().unwrap().abs() <= 1, "{report}");
    assert_eq!((report["spacing_from"].clone(), report["spacing_nm"].clone()), (json!("three_widths"), json!(3 * DEFAULT_WIDTH_NM)));
    assert_eq!(report["layout"], "spread");
    assert_eq!(report["replace_track_path"]["removed"], json!([middle]));
    assert!(report["bumps"].as_u64().unwrap() >= 1);
    assert!((measured(&mut s, &target, None) - length - 3_000_000).abs() <= 1_000, "the measurement agrees within 1 µm");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "one Undo restores the straight segment");
}

/// A pad-to-pad target is reached within 1 µm as `pcb.measure_routes` measures it, and the
/// reply's before, target and after lengths agree with the measurement.
#[test]
fn a_pad_to_pad_target_is_reached() {
    let (mut s, target, from, to, middle, away) = tunable();
    let before = measured(&mut s, &target, Some((&from, &to)));
    let goal = before + 4_321_000;
    let reply =
        tune(&mut s, json!({"track":middle,"target_length_nm":goal,"target":target,"from":from,"to":to,"amplitude_max_nm":3_000_000,"side":away}))
            .unwrap();
    let length = &reply["tune_track_length"]["length"];
    assert_eq!((length["scope"].clone(), length["before_nm"].clone(), length["target_nm"].clone()), (json!("path"), json!(before), json!(goal)));
    assert!(length["error_nm"].as_i64().unwrap().abs() <= 1);
    assert!((measured(&mut s, &target, Some((&from, &to))) - goal).abs() <= 1_000);
    let first = view(&s).tracks()[0].id;
    let error = tune(&mut s, json!({"track":first,"target_length_nm":goal - 1_000,"target":target,"amplitude_max_nm":3_000_000})).unwrap_err();
    assert!(error.contains("at or above"), "{error}");
}

/// The edit observer hears one committed edit per tuning, the nested track path replacement,
/// through `apply` and `execute` alike, and nothing for a dry run.
#[test]
fn the_edit_observer_hears_each_tuning_once() {
    use crate::edits::{CommittedEdit, EditObserver};
    use std::sync::{Arc, Mutex};
    #[derive(Debug, Default)]
    struct Log(Mutex<Vec<(String, u64)>>);
    impl EditObserver for Log {
        fn opened(&self, _: Arc<Project>) {}
        fn committed(&self, edit: CommittedEdit) {
            self.0.lock().unwrap().push((edit.command, edit.revision));
        }
    }
    let (mut s, _, _, _, middle, away) = tunable();
    let log = Arc::new(Log::default());
    s.observe_edits(Some(log.clone()));
    let request = |s: &Session, dry_run: bool| json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"side":away,"dry_run":dry_run,"expected_revision":s.revision()});
    s.apply(TUNE_TRACK_LENGTH, &request(&s, true)).unwrap();
    s.apply(TUNE_TRACK_LENGTH, &request(&s, false)).unwrap();
    let applied = s.revision();
    s.apply("edit.undo", &json!({})).unwrap();
    let undone = s.revision();
    s.execute(TUNE_TRACK_LENGTH, &request(&s, false)).unwrap();
    let executed = s.revision();
    let events = log.0.lock().unwrap().clone();
    let replaced = super::super::REPLACE_TRACK_PATH.to_owned();
    assert_eq!(events, [(replaced.clone(), applied), ("edit.undo".to_owned(), undone), (replaced, executed)]);
}

/// A pad-to-pad target on a segment that a stub meets partway along is refused, dry run or
/// not, since the path may use only part of the segment and a bump on the rest would not
/// lengthen it. The board stays unchanged.
#[test]
fn a_pad_to_pad_target_on_a_partly_walked_segment_is_refused() {
    let (mut s, target, from, to, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let mid = Point { x_nm: (segment.start.x_nm + segment.end.x_nm) / 2, y_nm: segment.start.y_nm };
    let offset = if away == "right" { 1_000_000 } else { -1_000_000 };
    route(&mut s, segment.layer, &[mid, Point { x_nm: mid.x_nm, y_nm: mid.y_nm + offset }]).unwrap();
    let goal = measured(&mut s, &target, Some((&from, &to))) + 1_000_000;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    for dry_run in [true, false] {
        let request = json!({"track":middle,"target_length_nm":goal,"target":target,"from":from,"to":to,"amplitude_max_nm":3_000_000,"side":away,"dry_run":dry_run});
        let error = tune(&mut s, request).unwrap_err();
        assert!(error.contains("partway along"), "{error}");
    }
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
}

/// A dry run plans and reports without touching the board, revision or history.
#[test]
fn a_dry_run_changes_nothing() {
    let (mut s, _, _, _, middle, away) = tunable();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let reply = tune(&mut s, json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"side":away,"dry_run":true})).unwrap();
    assert_eq!(reply["tune_track_length"]["dry_run"], true);
    assert_eq!(reply["tune_track_length"]["replace_track_path"]["added"], json!([]));
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
}

/// With `at_most`, `add_length_nm` is a cap: a length the segment cannot hold fills it with
/// full-height bumps and reports the capped request, a length it can hold is added exactly, and
/// the flag is refused with a target.
#[test]
fn at_most_fills_the_segment_up_to_the_cap() {
    let (mut s, target, _, _, middle, away) = tunable();
    let request = |add: i64| json!({"track":middle,"add_length_nm":add,"at_most":true,"amplitude_max_nm":2_000_000,"side":away,"dry_run":true});
    let filled = tune(&mut s, request(900_000_000)).unwrap();
    let report = &filled["tune_track_length"];
    let capped = report["requested_added_nm"].as_i64().unwrap();
    assert!(capped > 0 && capped < 900_000_000, "{report}");
    assert_eq!(report["amplitude_nm"], json!({"min": 2_000_000, "max": 2_000_000}), "every bump at full height");
    assert!(report["error_nm"].as_i64().unwrap().abs() <= 1, "{report}");
    // Half a millimetre less lowers the bumps by at most a quarter millimetre each, above the floor.
    let exact = tune(&mut s, request(capped - 500_000)).unwrap();
    assert_eq!(exact["tune_track_length"]["requested_added_nm"], capped - 500_000);
    let refused =
        tune(&mut s, json!({"track":middle,"target_length_nm":900_000_000,"target":target,"at_most":true,"amplitude_max_nm":2_000_000})).unwrap_err();
    assert!(refused.contains("at_most goes with add_length_nm"), "{refused}");
}

/// Copper of another net beside the segment blocks the bumps: the tuning is refused, names the
/// obstacle and leaves the board unchanged. A segment too short for one bump is refused too.
#[test]
fn blocked_or_short_segments_are_refused() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let offset = if away == "right" { 1_000_000 } else { -1_000_000 };
    let beside = [segment.start, segment.end].map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm + offset });
    route(&mut s, segment.layer, &beside).unwrap();
    let obstacle = view(&s).tracks().iter().find(|t| t.start == beside[0]).unwrap().id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let error = tune(&mut s, json!({"track":middle,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,"side":away})).unwrap_err();
    assert!(error.contains(&format!("overlap track {obstacle} (no net), inside the 200000 nm clearance")), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));

    let short = view(&s).tracks().iter().find(|t| t.id != middle && (t.end == segment.start || t.start == segment.start)).unwrap().id;
    let error = tune(&mut s, json!({"track":short,"add_length_nm":1_000_000,"amplitude_max_nm":3_000_000})).unwrap_err();
    assert!(error.contains("one bump needs"), "{error}");
    let error = tune(&mut s, json!({"track":middle,"amplitude_max_nm":3_000_000})).unwrap_err();
    assert!(error.contains("exactly one"), "{error}");
    assert_eq!(s.revision(), revision);
}

/// The default leg gap is the larger of the clearance rule and three track widths, and says
/// which applied; an explicit `spacing_nm` wins.
#[test]
fn the_default_spacing_is_the_larger_of_clearance_and_three_widths() {
    assert_eq!(default_spacing(200_000, 150_000), (450_000, "three_widths"));
    assert_eq!(default_spacing(500_000, 100_000), (500_000, "clearance_rule"));
    assert_eq!(default_spacing(300_000, 100_000), (300_000, "clearance_rule"));
    let (mut s, _, _, _, middle, away) = tunable();
    let reply = tune(&mut s, json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"side":away,"spacing_nm":300_000,"layout":"packed","dry_run":true}))
        .unwrap();
    let report = &reply["tune_track_length"];
    assert_eq!(
        (report["spacing_nm"].clone(), report["spacing_from"].clone(), report["layout"].clone()),
        (json!(300_000), json!("spacing_nm"), json!("packed"))
    );
}

/// A bump that comes near another net's track without touching it is refused with the object's
/// kind, net, the real edge-to-edge gap and the required clearance, not "0 nm". A gap 1 nm below
/// the clearance reads 199999 nm, not the rule value rounded up (#1871).
#[test]
fn a_near_miss_reports_the_real_gap_and_the_clearance() {
    for gap in [120_000, 199_999] {
        let (mut s, _, _, _, middle, away) = tunable();
        let request = json!({"track":middle,"add_length_nm":1_900_000,"amplitude_max_nm":1_600_000,"layout":"packed","side":away,"dry_run":true});
        let amplitude = tune(&mut s, request.clone()).unwrap()["tune_track_length"]["amplitude_nm"]["max"].as_i64().unwrap();
        let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
        // Bump top centerline at `amplitude`, so the copper gap is the offset less two half widths.
        let offset = amplitude + DEFAULT_WIDTH_NM + gap;
        let offset = if away == "right" { offset } else { -offset };
        let beside = [segment.start, segment.end].map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm + offset });
        route(&mut s, segment.layer, &beside).unwrap();
        let obstacle = view(&s).tracks().iter().find(|t| t.start == beside[0]).unwrap().id;
        let error = tune(&mut s, request).unwrap_err();
        assert!(error.contains(&format!("come {gap} nm from track {obstacle} (no net), inside the 200000 nm clearance")), "{error}");
    }
}

/// Same-net copper beyond the clearance rule but inside the requested leg spacing still blocks a
/// bump: the spacing check searches out to `spacing_nm`, not only to the clearance.
#[test]
fn same_net_copper_inside_the_spacing_is_refused_beyond_the_clearance() {
    let (mut s, _, _, _, middle, away) = tunable();
    let request = json!({"track":middle,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,"layout":"packed","side":away,"spacing_nm":600_000,"dry_run":true});
    let amplitude = tune(&mut s, request.clone()).unwrap()["tune_track_length"]["amplitude_nm"]["max"].as_i64().unwrap();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    // A stub hanging from the segment's end and running back under the bumps, 0.4 mm from their
    // tops: outside the 0.2 mm clearance, inside the 0.6 mm spacing.
    let offset = amplitude + DEFAULT_WIDTH_NM + 400_000;
    let offset = if away == "right" { offset } else { -offset };
    let corner = Point { x_nm: segment.end.x_nm, y_nm: segment.end.y_nm + offset };
    route(&mut s, segment.layer, &[segment.end, corner, Point { x_nm: segment.start.x_nm, y_nm: corner.y_nm }]).unwrap();
    let hanging = view(&s).tracks().iter().find(|t| t.start == corner).unwrap().id;
    let error = tune(&mut s, request).unwrap_err();
    assert!(error.contains(&format!("same-net track {hanging}")) && error.contains("inside the 600000 nm spacing"), "{error}");
}

/// A bump that would reach into a pad or via the segment already joins is refused: the route
/// would join the bump through that copper and bypass part of the meander, so the length would
/// not grow by the planned amount. Here a wide same-net via sits on the segment's start and the
/// range puts the only bump's first leg inside its land.
#[test]
fn a_bump_inside_a_pad_or_via_the_segment_joins_is_refused() {
    let (mut s, target, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    s.apply(
        crate::ADD_VIA,
        &json!({"at":segment.start,"via_diameter_nm":2_400_000,"via_drill_nm":1_000_000,"target":target,"expected_revision":s.revision()}),
    )
    .unwrap();
    let via = view(&s).vias()[0].id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    // One bump spans exactly the 1 mm lead-in to 4 mm, so its first leg starts 1 mm from the
    // via's centre, inside its 1.2 mm radius.
    let request = json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"layout":"packed","side":away,
        "from_nm":0,"to_nm":4_000_000});
    let error = tune(&mut s, request.clone()).unwrap_err();
    assert!(error.contains(&format!("reach into via {via}")) && error.contains("which the segment already joins"), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));

    // Clear of the via, the same addition is planned.
    let mut clear = request;
    (clear["from_nm"], clear["to_nm"], clear["dry_run"]) = (json!(1_500_000), json!(4_500_000), json!(true));
    tune(&mut s, clear).unwrap();
}

/// A bump may meet a same-net track the segment already joins only where it joins now:
/// touching it farther along would add a second route between the two junctions, and the
/// member's route would measure as ambiguous. Here a shallow spur leaves the segment's start
/// toward the bump side, and the first bump, 2 mm along, crosses it.
#[test]
fn a_bump_crossing_a_joined_spur_away_from_its_joint_is_refused() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let direction = (segment.end.x_nm - segment.start.x_nm).signum();
    let spur_end = Point { x_nm: segment.start.x_nm + direction * 6_000_000, y_nm: segment.start.y_nm + 1_200_000 };
    route(&mut s, segment.layer, &[segment.start, spur_end]).unwrap();
    let spur = view(&s).tracks().iter().find(|t| (t.start, t.end) == (segment.start, spur_end)).unwrap().id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let request = json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"layout":"packed","side":away,
        "from_nm":2_000_000,"to_nm":6_000_000});
    let error = tune(&mut s, request).unwrap_err();
    assert!(error.contains(&format!("track {spur}")) && error.contains("away from where the segment joins it"), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
}

/// Copper that joins the segment partway along, on the side away from the bumps, would be
/// left behind by a bump that lifts the track off it: the tuner refuses with its own reason
/// and a hint, and the same tune clear of the joint is planned (#2100).
#[test]
fn a_meander_lifting_the_track_off_a_partway_joint_is_refused() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let length = (segment.end.x_nm - segment.start.x_nm).abs();
    let mid = Point { x_nm: (segment.start.x_nm + segment.end.x_nm) / 2, y_nm: segment.start.y_nm };
    // The spur leaves the middle of the segment toward the pads, opposite the bumps.
    let spur_end = Point { x_nm: mid.x_nm, y_nm: mid.y_nm - 800_000 };
    route(&mut s, segment.layer, &[mid, spur_end]).unwrap();
    let spur = view(&s).tracks().iter().find(|t| (t.start, t.end) == (mid, spur_end)).unwrap().id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let request = json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"layout":"packed","side":away,"dry_run":true});
    let error = tune(&mut s, request).unwrap_err();
    assert!(error.contains(&format!("track {spur}")) && error.contains("joins the segment partway along") && error.contains("from_nm"), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
    // A smaller bump in the first 3 mm leaves the joint, 4 mm along, on straight track.
    assert!(length >= 8_000_000, "the fixture's segment is {length} nm");
    let clear = json!({"track":middle,"add_length_nm":1_000_000,"amplitude_max_nm":3_000_000,"layout":"packed","side":away,
        "spacing_nm":segment.width_nm,"from_nm":0,"to_nm":3_000_000,"dry_run":true});
    tune(&mut s, clear).unwrap();
}

/// The same refusal for a joined arc track: a quarter circle of 3 mm radius leaves the segment's
/// start toward the bump side, and the first bump, 2 mm along and over 2 mm tall, crosses it.
#[test]
fn a_bump_crossing_a_joined_arc_away_from_its_joint_is_refused() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let direction = (segment.end.x_nm - segment.start.x_nm).signum();
    let center = Point { x_nm: segment.start.x_nm, y_nm: segment.start.y_nm + 3_000_000 };
    let end = Point { x_nm: segment.start.x_nm + direction * 3_000_000, y_nm: center.y_nm };
    let arc = [Direction::Clockwise, Direction::Counterclockwise]
        .map(|turn| ArcTrack {
            id: Uuid::from_u128(0xa2c),
            layer: segment.layer,
            width_nm: segment.width_nm,
            center,
            start: segment.start,
            end,
            direction: turn,
        })
        .into_iter()
        .min_by_key(|arc| arc.length_nm().unwrap_or(i64::MAX))
        .unwrap();
    s.execute(SET_ARCS, &json!({"board":view(&s).target.board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let request = json!({"track":middle,"add_length_nm":4_000_000,"amplitude_max_nm":3_000_000,"layout":"packed","side":away,
        "from_nm":2_000_000,"to_nm":6_000_000});
    let error = tune(&mut s, request).unwrap_err();
    assert!(error.contains("away from where the segment joins it"), "{error}");
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
    // Bumps past the arc's reach leave its contact at the joint, and are planned.
    let length = (segment.end.x_nm - segment.start.x_nm).abs();
    assert!(length > 6_000_000, "the fixture's segment is {length} nm");
    let clear = json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":2_000_000,"layout":"packed","side":away,
        "from_nm":3_800_000,"to_nm":length - 1_000_000,"dry_run":true});
    tune(&mut s, clear).unwrap();
}

/// A spur that leaves the segment where a round bump rises and meets the same arc again farther
/// round would short part of the meander, so it is refused, although the two also meet at the joint. A
/// shorter spur that only meets the arc at the joint is fine.
#[test]
fn a_round_bump_meeting_a_joined_spur_twice_is_refused() {
    const WIDTH: i64 = 150_000;
    const RADIUS: i64 = 6 * WIDTH;
    for (share, twice) in [(1., true), (0.5, false)] {
        let mut s = routed_fixture();
        let (_, pads, _) = net_pads(&s);
        let (a, b) = (pads[0].2, pads[1].2);
        let y_nm = a.y_nm.max(b.y_nm) + 2_000_000;
        let (low_a, low_b) = (Point { x_nm: a.x_nm, y_nm }, Point { x_nm: b.x_nm, y_nm });
        let (layer, direction) = (copper_layers(&s)[0], (b.x_nm - a.x_nm).signum());
        let from = ((b.x_nm - a.x_nm).abs() - 4 * RADIUS) / 2;
        // The arc turns a quarter circle away from the segment; the spur is a chord of its first 75 degrees.
        let turned = 75_f64.to_radians();
        let joint = Point { x_nm: low_a.x_nm + direction * from, y_nm };
        let tip = Point {
            x_nm: joint.x_nm + direction * (share * RADIUS as f64 * turned.sin()).round() as i64,
            y_nm: y_nm + (share * RADIUS as f64 * (1. - turned.cos())).round() as i64,
        };
        for points in [vec![a, low_a, low_b, b], vec![joint, tip]] {
            let params = json!({"layer":layer,"points":points,"width_nm":WIDTH,"expected_revision":s.revision()});
            s.execute(ADD_TRACKS, &params).unwrap();
        }
        let middle = view(&s).tracks().iter().find(|t| (t.start, t.end) == (low_a, low_b)).unwrap().id;
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let request = json!({"track":middle,"add_length_nm":50_000_000,"at_most":true,"amplitude_max_nm":2 * RADIUS,"corners":"round",
            "layout":"packed","side":if direction > 0 { "right" } else { "left" },"spacing_nm":2 * RADIUS - WIDTH,
            "from_nm":from,"to_nm":from + 4 * RADIUS,"dry_run":true});
        let reply = tune(&mut s, request);
        if twice {
            let error = reply.unwrap_err();
            assert!(error.contains("away from where the segment joins it"), "{error}");
        } else {
            reply.unwrap();
        }
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// A contact with a circular track is measured on the arc, so it moves along the arc with the
/// track that meets it. The segment meets a quarter circle at its start; a bump leg 2 mm along
/// crosses the arc there, well away from that joint, which the plain gap midpoint (the arc's
/// fixed sweep midpoint for both) could not tell apart.
#[test]
fn a_contact_with_an_arc_is_measured_on_the_arc() {
    use crate::board::arc::{ArcTrack, Direction};
    let quarter = [Direction::Clockwise, Direction::Counterclockwise]
        .map(|direction| ArcTrack {
            id: Uuid::from_u128(0xa2c),
            layer: Uuid::from_u128(1),
            width_nm: 250_000,
            center: Point { x_nm: 0, y_nm: 3_000_000 },
            start: Point { x_nm: 0, y_nm: 0 },
            end: Point { x_nm: 3_000_000, y_nm: 3_000_000 },
            direction,
        })
        .into_iter()
        .min_by_key(|arc| arc.length_nm().unwrap_or(i64::MAX))
        .unwrap();
    let arc = PadContour::circular(&quarter).unwrap();
    let segment = PadContour::capsule(Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 8_000_000, y_nm: 0 }, 125_000.);
    let leg = PadContour::capsule(Point { x_nm: 2_000_000, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }, 125_000.);
    let (joint, crossing) = (contact(&segment, &arc), contact(&leg, &arc));
    assert!(joint.x_nm.abs() <= 250_000 && joint.y_nm.abs() <= 250_000, "the joint is at the arc's start: {joint:?}");
    // The arc passes x = 2 mm at y = 3 - sqrt(5) mm.
    assert!((crossing.x_nm - 2_000_000).abs() <= 250_000 && (crossing.y_nm - 763_932).abs() <= 250_000, "{crossing:?}");
}

/// Two contacts with an arc stay apart however large the arc is for its width: a spur runs from the
/// start of a 10 mm quarter circle, 10 um wide, to a point 12 degrees round it, and is 55 um off it in
/// between. A spur that stays on the arc is one contact.
#[test]
fn contacts_with_a_large_thin_arc_stay_apart() {
    use crate::board::arc::{ArcTrack, Direction};
    const WIDTH: i64 = 10_000;
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa2c),
        layer: Uuid::from_u128(1),
        width_nm: WIDTH,
        center: at(0, 10_000_000),
        start: at(0, 0),
        end: at(10_000_000, 10_000_000),
        direction: Direction::Clockwise,
    };
    let arc = PadContour::circular(&arc).unwrap();
    let spur = |end| PadContour::capsule(at(0, 0), end, WIDTH as f64 / 2.);
    let stretches = bump_contacts(&arc, &spur(at(2_079_117, 218_524)), WIDTH);
    assert_eq!(stretches.len(), 2, "{stretches:?}");
    assert!(stretches[1].iter().all(|contact| contact.x_nm > 1_500_000), "{stretches:?}");
    assert_eq!(bump_contacts(&arc, &spur(at(100_000, 500)), WIDTH).len(), 1);
}

/// Left and right are seen looking from the segment's start point to its end point on screen,
/// y down: on the fixture's horizontal segment, the side named `away` puts every new vertex
/// below the line (larger y), away from the pads above it.
#[test]
fn the_named_side_holds_on_the_board() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    assert_eq!(away, if segment.start.x_nm < segment.end.x_nm { "right" } else { "left" });
    let reply = tune(&mut s, json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"side":away})).unwrap();
    assert_eq!(reply["tune_track_length"]["segment"], json!({"start": segment.start, "end": segment.end}));
    let added: Vec<Uuid> = serde_json::from_value(reply["tune_track_length"]["replace_track_path"]["added"].clone()).unwrap();
    let tracks: Vec<_> = view(&s).tracks().iter().filter(|t| added.contains(&t.id)).cloned().collect();
    assert!(tracks.iter().all(|t| t.start.y_nm >= segment.start.y_nm && t.end.y_nm >= segment.start.y_nm));
    assert!(tracks.iter().any(|t| t.start.y_nm > segment.start.y_nm));
}

/// `from_nm` and `to_nm` steer the meander off a crowded stretch: copper beside the last 3/8
/// of the segment blocks a full-length tuning, while a range over the first 9/16 succeeds and
/// keeps every bump inside it. A range past the segment's end is refused.
#[test]
fn a_range_avoids_a_crowded_stretch() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let length = segment.length_nm();
    let (sx, ex) = (segment.start.x_nm, segment.end.x_nm);
    let at = |along: i64| sx + (ex - sx).signum() * along;
    let offset = if away == "right" { 1_000_000 } else { -1_000_000 };
    let y_nm = segment.start.y_nm + offset;
    route(&mut s, segment.layer, &[Point { x_nm: at(length * 5 / 8), y_nm }, Point { x_nm: ex, y_nm }]).unwrap();
    let request = json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"side":away});
    let error = tune(&mut s, request.clone()).unwrap_err();
    assert!(error.contains("overlap track"), "{error}");

    let mut ranged = request.clone();
    (ranged["from_nm"], ranged["to_nm"]) = (json!(0), json!(length * 9 / 16));
    let reply = tune(&mut s, ranged).unwrap();
    let report = &reply["tune_track_length"];
    assert_eq!((report["from_nm"].clone(), report["to_nm"].clone()), (json!(0), json!(length * 9 / 16)));
    assert!(report["error_nm"].as_i64().unwrap().abs() <= 1);
    let added: Vec<Uuid> = serde_json::from_value(report["replace_track_path"]["added"].clone()).unwrap();
    let bent: Vec<Point> =
        view(&s).tracks().iter().filter(|t| added.contains(&t.id)).flat_map(|t| [t.start, t.end]).filter(|p| p.y_nm != segment.start.y_nm).collect();
    assert!(!bent.is_empty() && bent.iter().all(|p| (p.x_nm - sx).abs() <= length * 9 / 16), "{bent:?}");

    let (mut s, _, _, _, middle, _) = tunable();
    let error = tune(&mut s, json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"to_nm":length + 10})).unwrap_err();
    assert!(error.contains("0 <= from_nm < to_nm"), "{error}");
}

/// The published schema requires `from` and `to` together, as tuning refuses one pad alone.
#[test]
fn the_schema_requires_both_pads_or_neither() {
    let command = crate::catalog().iter().find(|command| command.id == TUNE_TRACK_LENGTH).unwrap();
    assert_eq!(command.to_json()["params"]["dependentRequired"], serde_json::json!({"from": ["to"], "to": ["from"]}));
}

/// Planning runs inside the copper job against its captured snapshot, as the live editor's
/// worker runs it: preparing and stepping the job leaves the session untouched, a concurrent
/// edit before publication makes the prepared tuning stale with the board unchanged, and a
/// current one publishes the same plan as the direct command, in one undo step.
#[test]
fn the_tuning_job_plans_off_the_session_and_refuses_a_stale_publication() {
    let (mut s, _, _, _, middle, away) = tunable();
    let params =
        |s: &Session| json!({"track":middle,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,"side":away,"expected_revision":s.revision()});
    let snapshot = s.snapshot().unwrap();
    let mut job = s.prepare_copper_edit(TUNE_TRACK_LENGTH, &params(&s)).unwrap();
    assert!(!job.step(usize::MAX), "planning yields before the replacement");
    while !job.step(usize::MAX) {}
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "preparation is read-only");
    let prepared = job.take_result().unwrap().unwrap();
    s.apply("project.rename", &json!({"name":"Concurrent edit"})).unwrap();
    let renamed = s.snapshot().unwrap();
    let stale = s.commit_copper_edit_with_report(prepared).unwrap_err().to_string();
    assert!(stale.contains("stale"), "{stale}");
    assert!(std::sync::Arc::ptr_eq(&renamed, &s.snapshot().unwrap()), "a stale tuning publishes nothing");

    let mut job = s.prepare_copper_edit(TUNE_TRACK_LENGTH, &params(&s)).unwrap();
    while !job.step(usize::MAX) {}
    let (revision, report) = s.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let mut report = report.unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(report["tune_track_length"]["replace_track_path"]["removed"], json!([middle]));
    s.apply("edit.undo", &json!({})).unwrap();
    assert!(std::sync::Arc::ptr_eq(&renamed, &s.snapshot().unwrap()), "one Undo restores the segment");
    let direct_params = params(&s);
    let mut direct = tune(&mut s, direct_params).unwrap();
    for reply in [&mut report, &mut direct] {
        reply["tune_track_length"].as_object_mut().unwrap().remove("replace_track_path");
    }
    assert_eq!(report["tune_track_length"], direct["tune_track_length"]);
}

/// The meander keeps the edge clearance of the net's class, as DRC checks it, not only the
/// board's own: a tuning that fits 6 mm above the board edge is refused once the net's class
/// asks for 5 mm, and nothing changes.
#[test]
fn a_meander_keeps_its_net_class_edge_clearance() {
    let (mut s, target, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let (bottom_mm, left_mm) = ((segment.start.y_nm + 6_000_000) / 1_000_000, segment.start.x_nm.min(segment.end.x_nm) / 1_000_000 - 20);
    crate::board::drc::tests::outline_square(&mut s, left_mm, bottom_mm - 100, 100);
    let params = json!({"track":middle,"add_length_nm":2_000_000,"amplitude_max_nm":3_000_000,"side":away,"dry_run":true});
    tune(&mut s, params.clone()).expect("the board's own edge clearance is met");
    let run = |s: &mut Session, command: &str, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.execute(command, &params).unwrap();
    };
    run(&mut s, crate::net_classes::CREATE, json!({"name":"Strict","rules":{"edge_clearance_nm":5_000_000}}));
    let class = s.project().unwrap().net_classes().definitions[0].id;
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    let revision = s.revision();
    let error = tune(&mut s, params).unwrap_err();
    assert!(error.contains("within the 5000000 nm edge clearance"), "{error}");
    assert_eq!(s.revision(), revision);
}

/// Round bumps replace the segment by straight tracks and circular arcs in one undo step. The net
/// measures longer by the request, a save keeps the arcs and one Undo restores the segment.
#[test]
fn round_bumps_become_arcs_in_one_undo_step() {
    let (mut s, target, from, to, middle, away) = tunable();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let length = measured(&mut s, &target, Some((&from, &to)));
    let revision = s.revision();
    let params = json!({"track":middle,"corners":"round","target_length_nm":length + 3_000_000,"target":target,"from":from,"to":to,
        "amplitude_max_nm":3_000_000,"side":away});
    let mut dry = params.clone();
    dry["dry_run"] = json!(true);
    let previewed = tune(&mut s, dry).unwrap();
    assert_eq!((s.revision(), view(&s).arc_tracks().len()), (revision, 0), "a dry run adds nothing");
    let reply = tune(&mut s, params).unwrap();
    let report = &reply["tune_track_length"];
    assert_eq!(s.revision(), revision + 1);
    assert_eq!((&report["points"], &report["arcs"]), (&previewed["tune_track_length"]["points"], &previewed["tune_track_length"]["arcs"]));
    let arcs = report["arcs"].as_array().unwrap().len();
    assert!(arcs >= 3);
    assert_eq!(view(&s).arc_tracks().len(), arcs);
    assert_eq!(report["radius_nm"], json!((view(&s).arc_tracks()[0].width_nm * 4 + 1) / 2), "three widths of spacing and one of track");
    assert_eq!(report["chamfer_nm"], Value::Null);
    let pieces = report["points"].as_array().unwrap().len() - 1;
    assert_eq!(report["replace_track_path"]["added"].as_array().unwrap().len(), pieces);
    assert!((measured(&mut s, &target, Some((&from, &to))) - length - 3_000_000).abs() <= 1_000);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.arcs, s.project().unwrap().board.arcs);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Round bumps take their radius from the spacing, so a corner cut beside them is refused.
#[test]
fn a_corner_cut_does_not_go_with_round_bumps() {
    let (mut s, _, _, _, middle, away) = tunable();
    let params = json!({"track":middle,"corners":"round","chamfer_nm":50_000,"add_length_nm":3_000_000,"amplitude_max_nm":3_000_000,"side":away});
    assert!(tune(&mut s, params).unwrap_err().contains("chamfer_nm goes with corners chamfer"));
}

/// Round bumps keep only the straight track that what joins the segment calls for: none where the
/// route goes straight on or bends away, some where it bends toward the bumps, runs beside them or
/// ends on a via.
#[test]
fn round_bumps_start_close_to_a_harmless_end() {
    const MM: i64 = 1_000_000;
    // The least length of a 0.15 mm wide segment along +x that holds a whole half-circle bump on its right, toward +y.
    // The route comes from a pad well above it over the point `before`, relative to the segment.
    let shortest = |before: (i64, i64), via: bool| -> i64 {
        (24..=52)
            .map(|step| step * 50_000)
            .find(|&length| {
                let mut s = routed_fixture();
                let front = copper_layers(&s)[0];
                let pad = net_pads(&s).1[0].2;
                let start = Point { x_nm: pad.x_nm + 6 * MM, y_nm: pad.y_nm + 6 * MM };
                let end = Point { x_nm: start.x_nm + length, ..start };
                let points = [pad, Point { x_nm: start.x_nm + before.0, y_nm: start.y_nm + before.1 }, start, end];
                let params = json!({"layer":front,"width_nm":150_000,"points":points,"expected_revision":s.revision()});
                s.apply(crate::board::track::ADD_TRACKS, &params).unwrap();
                if via {
                    s.apply(crate::board::track::ADD_VIA, &json!({"at":start,"expected_revision":s.revision()})).unwrap();
                }
                let track = view(&s).tracks().iter().find(|t| (t.start, t.end) == (start, end)).unwrap().id;
                let params = json!({"track":track,"corners":"round","spacing_nm":450_000,"side":"right",
                    "amplitude_min_nm":600_000,"amplitude_max_nm":900_000,
                    "add_length_nm":10 * MM,"at_most":true});
                match tune(&mut s, params) {
                    Ok(_) => true,
                    Err(reason) => {
                        assert!(reason.contains("one bump needs at least"), "{length} {before:?} {via}: {reason}");
                        false
                    }
                }
            })
            .unwrap()
    };
    assert_eq!(shortest((-2 * MM, 0), false), 1_200_000, "straight on");
    assert_eq!(shortest((-2 * MM, -2 * MM), false), 1_200_000, "bends away");
    let toward = shortest((-2 * MM, 2 * MM), false);
    assert!((1_400_000..1_600_000).contains(&toward), "bends toward the bumps: {toward}");
    // The nearest leg is then one pitch from the track beside it.
    assert_eq!(shortest((0, 2 * MM), false), 1_500_000, "runs beside the bump");
    let via = shortest((-2 * MM, 0), true);
    assert!((1_500_000..=1_800_000).contains(&via), "a via at the end: {via}");
}

/// The `fit` layout finds a height that a neighbouring track leaves room for, without being told
/// it: the packed layout at the largest height hits the neighbour, and a neighbour closer than any
/// bump that reaches the length is named. The length is exact, and `at_most` does not go with it.
#[test]
fn the_fit_layout_finds_a_height_beside_a_neighbour() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let beside = |distance: i64| {
        let offset = if away == "right" { distance } else { -distance };
        [segment.start, segment.end].map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm + offset })
    };
    let request = |layout: &str, corners: &str| {
        json!({"track":middle,"add_length_nm":1_500_000,"amplitude_max_nm":10_000_000,"spacing_nm":200_000,"side":away,
            "layout":layout,"corners":corners,"dry_run":true})
    };
    let free = tune(&mut s, request("fit", "round")).unwrap()["tune_track_length"].clone();
    let height = free["amplitude_nm"]["max"].as_i64().unwrap();
    assert!(height >= 400_000, "half circles come first where there is room: {free}");
    // A bump of the least height that is tried is refused here, and a lower wave takes its place.
    let tight = beside(height + segment.width_nm + 200_000 - 5_000);
    route(&mut s, segment.layer, &tight).unwrap();
    let lower = tune(&mut s, request("fit", "round")).unwrap()["tune_track_length"].clone();
    assert!(lower["amplitude_nm"]["max"].as_i64().unwrap() < height && lower["bumps"].as_u64() > free["bumps"].as_u64(), "{lower}");
    s.apply("edit.undo", &json!({})).unwrap();
    // Room for the height that was found, with the 0.2 mm clearance and both half widths, and little more.
    let room = beside(height + segment.width_nm + 200_000 + 20_000);
    route(&mut s, segment.layer, &room).unwrap();
    assert!(tune(&mut s, request("packed", "round")).unwrap_err().contains("inside the 200000 nm clearance"));
    let fitted = tune(&mut s, request("fit", "round")).unwrap()["tune_track_length"].clone();
    assert_eq!(fitted["points"], free["points"]);
    assert!((fitted["added_nm"].as_i64().unwrap() - 1_500_000).abs() <= 1_000, "{fitted}");
    let error =
        tune(&mut s, json!({"track":middle,"add_length_nm":1_500_000,"at_most":true,"amplitude_max_nm":1_000_000,"layout":"fit"})).unwrap_err();
    assert!(error.contains("layout fit needs the exact length"), "{error}");

    let close = beside(450_000);
    route(&mut s, segment.layer, &close).unwrap();
    let error = tune(&mut s, request("fit", "round")).unwrap_err();
    assert!(error.contains("clearance"), "{error}");
}

/// Where something stands beside the middle of the segment, the `fit` layout moves the bumps along
/// it to a free stretch, where the packed layout is refused.
#[test]
fn the_fit_layout_moves_the_bumps_past_an_obstacle() {
    let (mut s, _, _, _, middle, away) = tunable();
    let segment = view(&s).tracks().iter().find(|t| t.id == middle).cloned().unwrap();
    let sign = if away == "right" { 1 } else { -1 };
    let at = (segment.start.x_nm + segment.end.x_nm) / 2;
    let post = [450_000, 6_000_000].map(|y| Point { x_nm: at, y_nm: segment.start.y_nm + sign * y });
    route(&mut s, segment.layer, &post).unwrap();
    let request = |layout: &str| {
        json!({"track":middle,"add_length_nm":300_000,"amplitude_max_nm":10_000_000,"spacing_nm":200_000,"side":away,
            "layout":layout,"corners":"round","dry_run":true})
    };
    assert!(tune(&mut s, request("packed")).unwrap_err().contains("clearance"));
    let fitted = tune(&mut s, request("fit")).unwrap()["tune_track_length"].clone();
    assert!((fitted["added_nm"].as_i64().unwrap() - 300_000).abs() <= 1_000, "{fitted}");
    let points: Vec<Point> = serde_json::from_value(fitted["points"].clone()).unwrap();
    let off: Vec<i64> = points.iter().filter(|p| p.y_nm != segment.start.y_nm).map(|p| p.x_nm).collect();
    assert!(!off.is_empty() && (off.iter().all(|x| *x < at) || off.iter().all(|x| *x > at)), "{off:?}");

    // Pointed at either end, the bumps sit at that end; pointed at the obstacle, beside it.
    let length = (segment.end.x_nm - segment.start.x_nm).abs();
    let centre = |s: &mut Session, near: i64| -> i64 {
        let mut request = request("fit");
        request["near_nm"] = json!(near);
        let report = tune(s, request).unwrap()["tune_track_length"].clone();
        let points: Vec<Point> = serde_json::from_value(report["points"].clone()).unwrap();
        let off: Vec<i64> = points.iter().filter(|p| p.y_nm != segment.start.y_nm).map(|p| (p.x_nm - segment.start.x_nm).abs()).collect();
        (off.iter().min().unwrap() + off.iter().max().unwrap()) / 2
    };
    let (start, beside, end) = (centre(&mut s, 0), centre(&mut s, length / 2 + 1_000), centre(&mut s, length));
    assert!(start < length / 4 && end > length * 3 / 4, "{start} {end} of {length}");
    assert!((beside - length / 2).abs() < (start - length / 2).abs(), "{beside} is nearer the middle than {start}");
    let mut packed = request("packed");
    packed["near_nm"] = json!(0);
    assert!(tune(&mut s, packed).unwrap_err().contains("near_nm goes with layout fit"));
}

/// A pair's reason comes from the side without a length, not from a note about the measured one;
/// with both sides measured, as for a pair that needs review, the pair's own first reason is given.
#[test]
fn a_missing_pair_length_is_explained_by_its_unmeasured_side() {
    use crate::{
        board::{matching_groups::report::pair_length, route_length::MemberLength},
        nets::{Pair, PairState},
    };
    let side = |status: &'static str, reason: &str| MemberLength::missing(None, status, vec![reason.to_owned()], Vec::new());
    let mut pair =
        Pair { id: Uuid::from_u128(1), positive: Uuid::from_u128(2), negative: Uuid::from_u128(3), name: "D".into(), state: PairState::Active {} };
    let note = || side("measured", "a via barrel has no known height");
    let open = || side("not_connected", "no routed copper joins the two pads");
    for length in [pair_length(&pair, note(), open()), pair_length(&pair, open(), note())] {
        assert_eq!(missing_reason(&length), Some("no routed copper joins the two pads"), "{:?}", length.reasons);
    }
    pair.state = PairState::NeedsReview { reason: "renamed".into() };
    assert_eq!(missing_reason(&pair_length(&pair, note(), note())), Some("the pair needs review: renamed"));
    assert_eq!(missing_reason(&open()), Some("no routed copper joins the two pads"));
}
