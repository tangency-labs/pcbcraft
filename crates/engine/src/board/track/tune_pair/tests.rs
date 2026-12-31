//! `pcb.tune_pair_length` through the shared command path, on the differential pair the pair
//! router's fixture saves and routes. Every part, net, pair, track and group enters through the
//! ordinary commands.
use super::*;
use crate::{
    ADD_TRACKS, SET_COPPER_LOCKED, SET_FOOTPRINT_TRANSFORM,
    board::{
        matching_groups::{CREATE, report::REPORT},
        track::{
            pair_route::tests::{Fixture, MM, apply, fixture, p, request, route},
            tests::{route as add_track, view},
        },
    },
    error_codes::ErrorCode,
    nets::{ClassTarget, PROMOTE, State},
    persistence::encode_documents,
};

/// The fixture's pair routed straight along y = 6 mm from x = 7 mm to 23 mm and out to its end
/// pads, 0.2 mm wide with a 0.2 mm gap. Returns the fixture and the two coupled segments, the
/// positive one from (7, 5.8) mm to (23, 5.8) mm and the negative one from (7, 6.2) mm to
/// (23, 6.2) mm, both drawn left to right, so `right` bumps grow toward +y.
fn routed() -> (Fixture, [Uuid; 2]) {
    let mut f = fixture();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    params["end_positive"] = f.end[0].clone();
    params["end_negative"] = f.end[1].clone();
    route(&mut f.s, params).unwrap();
    let between = |s: &Session, a: Point, b: Point| view(s).tracks().iter().find(|t| (t.start, t.end) == (a, b)).unwrap().id;
    let positive = between(&f.s, p(7 * MM, 5_800_000), p(23 * MM, 5_800_000));
    let negative = between(&f.s, p(7 * MM, 6_200_000), p(23 * MM, 6_200_000));
    (f, [positive, negative])
}

/// A tuning request for the two coupled segments, bumps toward +y below the pair, clear of the
/// pads above it.
fn tuning(pair: Uuid, tracks: [Uuid; 2], extra: Value) -> Value {
    let mut params = json!({"pair":pair,"positive_track":tracks[0],"negative_track":tracks[1],"amplitude_max_nm":3 * MM,"side":"right"});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    params
}

/// Run the command at the current revision and return its reply or the refusal.
fn tune(s: &mut Session, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(TUNE_PAIR_LENGTH, &params)
}

/// The pair's mean length and each side's length, measured as a matching group measures a pair
/// member.
fn lengths(s: &Session, pair: Uuid) -> (i64, i64, i64) {
    let measured = matching_groups::report::measure_member(s.project().unwrap(), view(s), Member::Pair { pair }).unwrap();
    assert_eq!(measured.status, "measured", "{measured:?}");
    let detail = measured.pair.clone().unwrap();
    (measured.length_nm.unwrap(), detail["positive"]["length_nm"].as_i64().unwrap(), detail["negative"]["length_nm"].as_i64().unwrap())
}

/// The tracks of `ids` as board segments.
fn segments(s: &Session, ids: &Value) -> Vec<(Point, Point)> {
    let ids: Vec<Uuid> = serde_json::from_value(ids.clone()).unwrap();
    view(s).tracks().iter().filter(|t| ids.contains(&t.id)).map(|t| (t.start, t.end)).collect()
}

/// The pad given as `{"footprint", "pad"}`: its centre.
fn pad_centre(s: &Session, address: &Value) -> Point {
    view(s)
        .footprints()
        .find(|footprint| footprint.id == address["footprint"])
        .and_then(|footprint| footprint.pads.into_iter().find(|pad| pad.number == address["pad"]))
        .unwrap()
        .center
}

/// Draw a polyline of 0.2 mm track on the fixture's layer.
fn draw(f: &mut Fixture, points: &[Point]) {
    let layer = f.layer;
    apply(&mut f.s, ADD_TRACKS, json!({"layer":layer,"width_nm":200_000,"points":points}));
}

/// The track drawn from `a` to `b`.
fn segment(s: &Session, a: Point, b: Point) -> Uuid {
    view(s).tracks().iter().find(|t| (t.start, t.end) == (a, b)).unwrap().id
}

/// The perpendicular distance of `c` from the line through `a` and `b`.
fn off_line(a: Point, b: Point, c: Point) -> f64 {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    (((c.x_nm - a.x_nm) as f64 * dy - (c.y_nm - a.y_nm) as f64 * dx) / dx.hypot(dy)).abs()
}

/// Check an applied tuning against the two straight tracks it replaced, `original` positive
/// then negative, each from its start to its end. Each new path ends exactly on its track's
/// two ends and leaves them along the track's own line (within 3 nm of it); no new segment is
/// shorter than 1 µm; the two new paths are never closer, centre to centre, than the original
/// tracks rounded down to a whole nanometre, nor more than 5 nm further apart than them; and the
/// reported added skew is at most `skew_nm`.
fn check_tuned(s: &Session, reply: &Value, original: [(Point, Point); 2], skew_nm: i64) {
    let report = &reply["tune_pair_length"];
    let runs = &report["replace_track_path"]["runs"];
    let new = [segments(s, &runs[0]["added"]), segments(s, &runs[1]["added"])];
    for (path, (a, b)) in new.iter().zip(original) {
        let points: Vec<Point> = path.iter().flat_map(|(x, y)| [*x, *y]).collect();
        let mut ends: Vec<Point> = points.iter().copied().filter(|point| points.iter().filter(|other| *other == point).count() == 1).collect();
        ends.sort_by_key(|point| (point.x_nm, point.y_nm));
        let mut own = vec![a, b];
        own.sort_by_key(|point| (point.x_nm, point.y_nm));
        assert_eq!(ends, own, "the new path ends on the track's own ends: {path:?}");
        for (x, y) in path {
            assert!(geometry::distance(*x, *y) >= 1_000., "a {:.0} nm stub from {x:?} to {y:?}", geometry::distance(*x, *y));
        }
        for (x, y) in path.iter().filter(|(x, y)| own.contains(x) || own.contains(y)) {
            for point in [x, y] {
                assert!(off_line(a, b, *point) <= 3., "{point:?} is {:.1} nm off the track's line", off_line(a, b, *point));
            }
        }
    }
    let line = |(a, b): (Point, Point)| PadContour::capsule(a, b, 0.);
    let before = line(original[0]).gap(&line(original[1]));
    let after =
        new[0].iter().flat_map(|positive| new[1].iter().map(move |negative| line(*positive).gap(&line(*negative)))).fold(f64::INFINITY, f64::min);
    assert!(after >= before.floor() - 1e-6 && after <= before + 5., "the tracks were {before} nm apart and are now {after} nm");
    let skew = report["skew_added_nm"].as_i64().unwrap();
    assert!(skew.abs() <= skew_nm, "{skew} nm of skew added: {report:#}");
}

/// Adding a length meanders both tracks in one undo step: each side and the pair's mean grow by
/// the request within 1 µm, the skew changes by at most 5 nm (6 nm measured, as each side's
/// length rounds to a whole nanometre), the two new tracks keep the 0.2 mm gap everywhere, and
/// one Undo restores both straight segments byte for byte.
#[test]
fn adding_a_length_lengthens_both_tracks_alike_in_one_undo_step() {
    let (mut f, tracks) = routed();
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let (mean, positive, negative) = lengths(&f.s, f.pair);
    let revision = f.s.revision();
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM}))).unwrap();
    assert_eq!(f.s.revision(), revision + 1, "one tuning is one edit");
    let report = &reply["tune_pair_length"];
    assert_eq!(report["requested_added_nm"], 5 * MM);
    assert_eq!((report["width_nm"].clone(), report["gap_nm"].clone()), (json!(200_000), json!(200_000)));
    // The default spacing is three widths (0.6 mm), over the 0.2 mm clearance rule.
    assert_eq!((report["spacing_nm"].clone(), report["spacing_from"].clone()), (json!(600_000), json!("three_widths")));
    // Two bumps of about 1.95 mm on the 16 mm run: one bump at the 1.8 mm floor adds too little,
    // three would sit below it.
    assert_eq!(report["bumps"], 2, "{report:#}");
    assert_eq!(report["run"], json!({"start":p(7 * MM, 6 * MM),"end":p(23 * MM, 6 * MM),"length_nm":16 * MM}));
    assert!(report["error_nm"].as_i64().unwrap().abs() <= 1_000, "{report:#}");
    assert!(report["skew_added_nm"].as_i64().unwrap().abs() <= 5, "a symmetric bump adds no skew: {report:#}");
    assert_eq!(report["length"], Value::Null, "an added length measures nothing");
    let runs = &report["replace_track_path"]["runs"];
    assert_eq!((runs[0]["removed"].clone(), runs[1]["removed"].clone()), (json!([tracks[0]]), json!([tracks[1]])));

    let (mean_after, positive_after, negative_after) = lengths(&f.s, f.pair);
    for (side, grown) in [("mean", mean_after - mean), ("positive", positive_after - positive), ("negative", negative_after - negative)] {
        assert!((grown - 5 * MM).abs() <= 1_000, "{side} grew {grown} nm");
    }
    assert!(((positive_after - negative_after) - (positive - negative)).abs() <= 6, "the skew is kept");

    // Every new positive segment keeps the gap to every new negative segment, edge to edge.
    let half = 100_000.;
    let (new_positive, new_negative) = (segments(&f.s, &runs[0]["added"]), segments(&f.s, &runs[1]["added"]));
    let gap = new_positive
        .iter()
        .flat_map(|a| new_negative.iter().map(move |b| PadContour::capsule(a.0, a.1, half).gap(&PadContour::capsule(b.0, b.1, half))))
        .fold(f64::INFINITY, f64::min);
    assert!((199_999.5..200_004.).contains(&gap), "the closest approach is {gap} nm");
    assert!(new_positive.iter().chain(&new_negative).all(|(a, b)| a.y_nm >= 5_800_000 && b.y_nm >= 5_800_000), "bumps grow toward +y");
    let original = [(p(7 * MM, 5_800_000), p(23 * MM, 5_800_000)), (p(7 * MM, 6_200_000), p(23 * MM, 6_200_000))];
    check_tuned(&f.s, &reply, original, 5);

    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(f.s.snapshot().unwrap()).unwrap(), before, "one Undo restores both straight segments");
}

/// A target for the pair's mean length is reached within 1 µm, and the report gives both
/// sides' lengths and the skew before and after. A target at or below the current mean is
/// refused with the board unchanged.
#[test]
fn a_target_mean_is_reached_and_reported_per_side() {
    let (mut f, tracks) = routed();
    let (mean, positive, negative) = lengths(&f.s, f.pair);
    let revision = f.s.revision();
    let error = tune(&mut f.s, tuning(f.pair, tracks, json!({"target_length_nm":mean}))).unwrap_err();
    assert!(error.to_string().contains("at or above"), "{error}");
    assert_eq!(f.s.revision(), revision);

    let goal = mean + 3_456_000;
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"target_length_nm":goal}))).unwrap();
    let length = &reply["tune_pair_length"]["length"];
    assert_eq!((length["scope"].clone(), length["before_nm"].clone(), length["target_nm"].clone()), (json!("pair"), json!(mean), json!(goal)));
    assert!(length["error_nm"].as_i64().unwrap().abs() <= 1_000, "{length:#}");
    assert_eq!(length["positive"]["before_nm"], positive);
    assert_eq!(length["negative"]["before_nm"], negative);
    assert_eq!(length["skew_nm"]["before"], positive - negative);
    let (mean_after, positive_after, negative_after) = lengths(&f.s, f.pair);
    assert!((mean_after - goal).abs() <= 1_000, "the pair measures {mean_after} nm against {goal} nm");
    assert!((length["positive"]["after_nm"].as_i64().unwrap() - positive_after).abs() <= 1_000, "{length:#}");
    assert!((length["negative"]["after_nm"].as_i64().unwrap() - negative_after).abs() <= 1_000, "{length:#}");
    assert!((length["skew_nm"]["after"].as_i64().unwrap() - (positive - negative)).abs() <= 1_000, "{length:#}");
}

/// A pair member tuned toward its matching group reaches the group's target, the longer net
/// member; the group report then passes, with the pair's skew inside the group's limit. A net
/// member of the same group is not this pair and is refused.
#[test]
fn a_pair_member_reaches_its_group_target() {
    let (mut f, tracks) = routed();
    // The spare part's pad 1 shares a net with pad 1 of the part at (5, 5) mm: save that net (a
    // no-op when it already has an identity), find its UUID through that pad's board net, and
    // route it the long way round, left of the parts and below the pair.
    let spare_symbol = f.s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).nth(4).unwrap();
    apply(&mut f.s, PROMOTE, json!({"anchor":{"symbol":spare_symbol,"terminal":"1"}}));
    let spare_net = {
        let (project, board) = (f.s.project().unwrap(), view(&f.s));
        let membership = board
            .footprints()
            .find(|footprint| footprint.id == f.spare)
            .and_then(|footprint| footprint.pads.into_iter().find(|pad| pad.number == "1"))
            .and_then(|pad| pad.net_membership)
            .unwrap();
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .find(|record| {
                let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
                matches!(crate::board::power::resolve_net_membership(project, board, &target), Ok((resolved, _)) if resolved == membership)
            })
            .unwrap()
            .id
    };
    let pad = |s: &Session, footprint: &str, number: &str| {
        view(s).footprints().find(|candidate| candidate.id == footprint).unwrap().pads.iter().find(|pad| pad.number == number).unwrap().center
    };
    let a = pad(&f.s, f.start[0]["footprint"].as_str().unwrap(), "1");
    let b = pad(&f.s, &f.spare.clone(), "1");
    add_track(&mut f.s, f.layer, &[a, p(3 * MM, a.y_nm), p(3 * MM, b.y_nm), b]).unwrap();
    let net_member = json!({"kind":"net","net":spare_net});
    let pair_member = json!({"kind":"pair","pair":f.pair});
    let created =
        f.s.execute(
            CREATE,
            &json!({"expected_revision":f.s.revision(),"name":"CSI lanes","members":[net_member,pair_member],
                "tolerance":{"kind":"absolute","length_nm":100_000},"max_pair_skew_nm":5_000}),
        )
        .unwrap();
    let group = created["matching_group"]["id"].clone();
    let evaluate = |s: &mut Session| s.execute(REPORT, &json!({"group":group})).unwrap()["matching_group_report"]["groups"][0].clone();
    let report = evaluate(&mut f.s);
    assert_eq!(report["status"], "fail", "the pair is shorter than the net: {report:#}");
    let target = report["target"]["length_nm"].as_i64().unwrap();

    let revision = f.s.revision();
    let error = tune(&mut f.s, tuning(f.pair, tracks, json!({"group":group,"member":net_member}))).unwrap_err();
    assert!(error.to_string().contains("must be a pair member"), "{error}");
    assert_eq!(f.s.revision(), revision);

    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"group":group,"member":pair_member}))).unwrap();
    let length = &reply["tune_pair_length"]["length"];
    assert_eq!((length["scope"].clone(), length["target_nm"].clone()), (json!("group_member"), json!(target)));
    assert_eq!(length["matching_group"]["basis"], "longest_member");
    assert_eq!(length["matching_group"]["member"], pair_member);
    let report = evaluate(&mut f.s);
    assert_eq!(report["status"], "pass", "{report:#}");
    let row = report["members"].as_array().unwrap().iter().find(|row| row["member"] == pair_member).unwrap().clone();
    assert!(row["deviation_nm"].as_i64().unwrap().abs() <= 1_000, "{row:#}");
    assert_eq!(row["pair_skew"]["within_limit"], true, "{row:#}");
}

/// Requests that do not describe one coupled run of the pair are refused with the board,
/// revision and history unchanged: swapped tracks (each off its role's net), a negative segment
/// that is not parallel, one that does not run beside the positive track, a locked track, and
/// copper of another net in a bump's way, named with its footprint.
#[test]
fn bad_requests_leave_the_board_unchanged() {
    let (mut f, tracks) = routed();
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let revision = f.s.revision();
    let add = json!({"add_length_nm":5 * MM});
    let refused =
        |f: &mut Fixture, positive: Uuid, negative: Uuid| tune(&mut f.s, tuning(f.pair, [positive, negative], add.clone())).unwrap_err().to_string();

    let error = refused(&mut f, tracks[1], tracks[0]);
    assert!(error.contains("positive_track") && error.contains("not the pair's positive net"), "{error}");
    // The negative fan-in, walked back from the run's start: a 45° leg from its pad and a short
    // straight leg into the run. Found by shape, so pad-entry changes in routing keep the test.
    let (diagonal, straight) = {
        let board = view(&f.s);
        let all = board.tracks();
        let (mut at, mut chain) = (p(7 * MM, 6_200_000), vec![tracks[1]]);
        while let Some(next) = all.iter().find(|t| !chain.contains(&t.id) && (t.start == at || t.end == at)) {
            at = if next.start == at { next.end } else { next.start };
            chain.push(next.id);
        }
        let legs: Vec<_> = chain[1..].iter().filter_map(|id| all.iter().find(|t| t.id == *id)).collect();
        let describe = || legs.iter().map(|t| format!("{:?}->{:?}", t.start, t.end)).collect::<Vec<_>>().join(", ");
        let diagonal = legs.iter().find(|t| t.start.x_nm != t.end.x_nm && t.start.y_nm != t.end.y_nm);
        let straight = legs.iter().find(|t| t.start.y_nm == t.end.y_nm);
        (
            diagonal.unwrap_or_else(|| panic!("no diagonal leg: {}", describe())).id,
            straight.unwrap_or_else(|| panic!("no straight leg: {}", describe())).id,
        )
    };
    let error = refused(&mut f, tracks[0], diagonal);
    assert!(error.contains("not parallel"), "{error}");
    let error = refused(&mut f, tracks[0], straight);
    assert!(error.contains("do not run side by side"), "{error}");
    let error = tune(&mut f.s, tuning(f.pair, tracks, json!({}))).unwrap_err().to_string();
    assert!(error.contains("exactly one"), "{error}");
    assert_eq!(f.s.revision(), revision);
    assert_eq!(encode_documents(f.s.snapshot().unwrap()).unwrap(), before, "refusals change nothing");

    // A part under the first bump: its pads are on other nets, so the meander would short them.
    let spare = f.spare.clone();
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":spare,"x_nm":11_600_000,"y_nm":7_500_000,"rotation":0}));
    let reference = view(&f.s).footprints().find(|footprint| footprint.id == spare).unwrap().reference.to_string();
    let (blocked, revision) = (encode_documents(f.s.snapshot().unwrap()).unwrap(), f.s.revision());
    let error = refused(&mut f, tracks[0], tracks[1]);
    assert!(error.contains("track's meander would") && error.contains(&format!("of {reference}")), "{error}");
    assert_eq!((f.s.revision(), encode_documents(f.s.snapshot().unwrap()).unwrap()), (revision, blocked));

    let board = f.s.project().unwrap().board_target().unwrap().board;
    apply(&mut f.s, SET_COPPER_LOCKED, json!({"board":board,"tracks":[tracks[1]],"locked":true}));
    let revision = f.s.revision();
    let error = tune(&mut f.s, tuning(f.pair, tracks, add.clone())).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.to_string().contains("is locked"), "{error}");
    assert_eq!(f.s.revision(), revision);
}

/// A dry run plans, checks and reports both tracks without touching the board, revision or
/// history; the applied tuning then reports the same plan.
#[test]
fn a_dry_run_changes_nothing() {
    let (mut f, tracks) = routed();
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let revision = f.s.revision();
    let preview = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"dry_run":true}))).unwrap();
    let report = &preview["tune_pair_length"];
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["replace_track_path"]["runs"][0]["added"], json!([]));
    assert_eq!(report["replace_track_path"]["runs"][1]["added"], json!([]));
    assert_eq!((f.s.revision(), encode_documents(f.s.snapshot().unwrap()).unwrap()), (revision, before));
    let applied = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM}))).unwrap();
    for key in ["bumps", "amplitude_nm", "added_nm", "skew_added_nm", "positive", "negative"] {
        assert_eq!(preview["tune_pair_length"][key], applied["tune_pair_length"][key], "{key}");
    }
}

/// With `at_most`, a cap the run cannot hold fills it, and every cap at and just above the
/// boundary between bump counts gets a requested length that never falls as the cap grows and
/// never passes it: the pair path uses the same cap rule as a single track (#2100).
#[test]
fn at_most_on_a_pair_never_gets_less_for_a_larger_cap() {
    let (mut f, tracks) = routed();
    let request = |s: &mut Session, cap: i64| {
        let reply = tune(s, tuning(f.pair, tracks, json!({"add_length_nm":cap,"at_most":true,"dry_run":true}))).unwrap();
        reply["tune_pair_length"]["requested_added_nm"].as_i64().unwrap()
    };
    let filled = request(&mut f.s, 900 * MM);
    assert!(filled > 0 && filled < 900 * MM, "{filled}");
    // The cap one bump's full height reaches, and the caps around it, step by step.
    let one = request(&mut f.s, 4 * MM);
    let mut previous = 0;
    for cap in (one - 3..=one + 3).chain([filled - 1, filled, filled + 1]) {
        let add = request(&mut f.s, cap);
        assert!(add <= cap && add >= previous, "cap {cap}: {add} after {previous}");
        previous = add;
    }
    assert_eq!(previous, filled, "a cap past what the run holds gets all of it");
}

/// One straight test track from `a` to `b` on `layer`, `width` wide.
fn track(layer: u128, width_nm: i64, a: Point, b: Point) -> Track {
    Track { id: Uuid::from_u128(1), locked: false, layer: Uuid::from_u128(layer), width_nm, start: a, end: b }
}

/// The refusal text of [`coupled_run`], or an empty string when the tracks form a run.
fn run_refusal(positive: &Track, negative: &Track) -> String {
    coupled_run(positive, negative).err().map(|error| error.to_string()).unwrap_or_default()
}

/// Two tracks form a coupled run only on one layer, at one width, parallel, apart by more than
/// their width and side by side; each refusal says what differs. A negative track drawn the
/// other way and shorter than the positive one runs beside it over its own extent.
#[test]
fn a_coupled_run_needs_parallel_tracks_side_by_side() {
    let positive = track(1, 200_000, p(0, 0), p(10 * MM, 0));
    assert!(run_refusal(&positive, &track(2, 200_000, p(0, 400_000), p(10 * MM, 400_000))).contains("on one layer"));
    assert!(run_refusal(&positive, &track(1, 250_000, p(0, 400_000), p(10 * MM, 400_000))).contains("at one width"));
    let skewed = run_refusal(&positive, &track(1, 200_000, p(0, 400_000), p(10 * MM, 403_000)));
    assert!(skewed.contains("not parallel") && skewed.contains("400000 nm") && skewed.contains("403000 nm"), "{skewed}");
    assert!(run_refusal(&positive, &track(1, 200_000, p(0, 200_000), p(10 * MM, 200_000))).contains("touch or overlap"));
    assert!(run_refusal(&positive, &track(1, 200_000, p(11 * MM, 400_000), p(20 * MM, 400_000))).contains("do not run side by side"));
    // A 0.2 mm track pair allows a gap up to 1 mm (more than four widths), but no more.
    assert_eq!(run_refusal(&positive, &track(1, 200_000, p(0, 1_200_000), p(10 * MM, 1_200_000))), "");
    let apart = run_refusal(&positive, &track(1, 200_000, p(0, 1_200_001), p(10 * MM, 1_200_001)));
    assert!(apart.contains("1000001 nm apart edge to edge") && apart.contains("not one coupled run"), "{apart}");
    // A 0.3 mm track pair allows four widths, 1.2 mm.
    let wide = track(1, 300_000, p(0, 0), p(10 * MM, 0));
    assert_eq!(run_refusal(&wide, &track(1, 300_000, p(0, 1_500_000), p(10 * MM, 1_500_000))), "");
    assert!(run_refusal(&wide, &track(1, 300_000, p(0, 1_500_002), p(10 * MM, 1_500_002))).contains("more than the 1200000 nm"));

    let Ok(run) = coupled_run(&positive, &track(1, 200_000, p(10 * MM, 400_000), p(2 * MM, 400_000))) else {
        panic!("a reversed, shorter negative track runs beside the positive one");
    };
    assert_eq!((run.from_nm, run.to_nm, run.offset_nm), (2. * MM as f64, 10. * MM as f64, -400_000.));
    assert_eq!((run.direction, run.normal), ((1., 0.), (0., -1.)));
}

/// Rounding away from the centerline never moves an offset vertex closer to it, and keeps
/// whole numbers.
#[test]
fn offset_vertices_round_away_from_the_centerline() {
    assert_eq!(away_from(10.2, 0.), 11);
    assert_eq!(away_from(-10.2, 0.), -11);
    assert_eq!(away_from(7.0, 3.5), 7);
    assert_eq!(away_from(3.0, 3.5), 3);
    assert_eq!(away_from(5.000_000_1, 0.), 5);
}

/// Bumps on both sides, packed in the middle of the run: the first bump goes left (toward -y),
/// the second right, and both tracks still keep their ends, the gap and the skew.
#[test]
fn bumps_on_both_sides_packed_keep_the_gap() {
    let (mut f, tracks) = routed();
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"side":"both","layout":"packed"}))).unwrap();
    let report = &reply["tune_pair_length"];
    assert_eq!((report["side"].clone(), report["layout"].clone(), report["bumps"].clone()), (json!("both"), json!("packed"), json!(2)), "{report:#}");
    let runs = &report["replace_track_path"]["runs"];
    let new: Vec<(Point, Point)> = [0, 1].iter().flat_map(|i| segments(&f.s, &runs[*i]["added"])).collect();
    assert!(new.iter().any(|(a, _)| a.y_nm < 5 * MM), "a bump rises above the pair");
    assert!(new.iter().any(|(a, _)| a.y_nm > 7 * MM), "a bump drops below the pair");
    let original = [(p(7 * MM, 5_800_000), p(23 * MM, 5_800_000)), (p(7 * MM, 6_200_000), p(23 * MM, 6_200_000))];
    check_tuned(&f.s, &reply, original, 5);
}

/// The `fit` layout moves a pair's bump past a track that stands below the middle of the run, to the
/// side nearest `near_nm`, and both tracks still keep their ends, the gap and the skew. The packed
/// layout, which stays in the middle, is refused there.
#[test]
fn the_fit_layout_moves_a_pairs_bump_past_an_obstacle() {
    let (mut f, tracks) = routed();
    draw(&mut f, &[p(15 * MM, 6_800_000), p(15 * MM, 12 * MM)]);
    let asked = |extra: Value| {
        let mut params = tuning(f.pair, tracks, json!({"add_length_nm":2_200_000,"amplitude_max_nm":20 * MM}));
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        params
    };
    let (packed, middle) = (asked(json!({"layout":"packed"})), asked(json!({"layout":"fit"})));
    let ends = [0, 16 * MM].map(|near| asked(json!({"layout":"fit","near_nm":near})));
    let capped = asked(json!({"layout":"fit","at_most":true}));
    assert!(tune(&mut f.s, packed).unwrap_err().to_string().contains("clearance"));
    assert!(tune(&mut f.s, capped).unwrap_err().to_string().contains("layout fit needs the exact length"));
    let original = [(p(7 * MM, 5_800_000), p(23 * MM, 5_800_000)), (p(7 * MM, 6_200_000), p(23 * MM, 6_200_000))];
    let mut centre = |params: Value| {
        let reply = tune(&mut f.s, params).unwrap();
        let report = &reply["tune_pair_length"];
        assert!(report["error_nm"].as_i64().unwrap().abs() <= 1_000, "{report:#}");
        check_tuned(&f.s, &reply, original, 5);
        let points: Vec<Point> = serde_json::from_value(report["negative"]["points"].clone()).unwrap();
        let off: Vec<i64> = points.iter().filter(|point| point.y_nm > 7 * MM).map(|point| point.x_nm).collect();
        f.s.apply("edit.undo", &json!({})).unwrap();
        (off.iter().min().unwrap() + off.iter().max().unwrap()) / 2
    };
    let middle = centre(middle);
    let [start, end] = ends.map(&mut centre);
    assert!(start < 11 * MM && end > 19 * MM, "{start} {end}");
    assert!((middle - 15 * MM).abs() < (start - 15 * MM).abs().min((end - 15 * MM).abs()), "{middle} is beside the obstacle");
}

/// A positive-net spur meeting the positive track where its first bump leaves the line stays,
/// although that bump crosses the old negative track: both old tracks leave the probe before
/// it combines the nets it touches, so the spur is not taken for a short to the negative net.
#[test]
fn a_spur_at_a_bump_base_stays_while_the_bump_crosses_the_old_negative_track() {
    let (mut f, tracks) = routed();
    let request =
        tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"amplitude_max_nm":4 * MM,"spacing_nm":600_000,"chamfer_nm":600_000,"layout":"packed"}));
    let reply = tune(&mut f.s, request.clone()).unwrap();
    let line = 5_800_000;
    let base = segments(&f.s, &reply["tune_pair_length"]["replace_track_path"]["runs"][0]["added"])
        .into_iter()
        .filter_map(|(a, b)| match (a.y_nm == line, b.y_nm == line) {
            (true, false) => Some(a),
            (false, true) => Some(b),
            _ => None,
        })
        .min_by_key(|point| point.x_nm)
        .unwrap();
    f.s.apply("edit.undo", &json!({})).unwrap();

    let tip = p(base.x_nm, line - MM / 2);
    draw(&mut f, &[base, tip]);
    let spur = segment(&f.s, base, tip);
    let reply = tune(&mut f.s, request).unwrap();
    assert!(reply["tune_pair_length"]["bumps"].as_u64().unwrap() >= 1, "{reply:#}");
    assert!(view(&f.s).tracks().iter().any(|track| track.id == spur), "the spur stays");
}

/// The reported mean after tuning follows the reported sides with a matching group's rule,
/// rounded down, so 0 and 1 nm sides give 0 nm even when the exact mean gain rounds to 1 nm;
/// with a side unknown it is the measured mean plus the gain, rounded.
#[test]
fn the_reported_mean_follows_the_reported_sides() {
    assert_eq!(reported_mean(0, 0.5, Some(0), Some(1)), 0);
    assert_eq!(reported_mean(10, 2.0, Some(12), Some(13)), 12);
    assert_eq!(reported_mean(-3, 0., Some(-3), Some(-4)), -4);
    assert_eq!(reported_mean(10, 0.6, None, Some(11)), 11);
}

/// The fixture's start pads, positive then negative.
fn start_pads(f: &Fixture) -> [Point; 2] {
    [pad_centre(&f.s, &f.start[0]), pad_centre(&f.s, &f.start[1])]
}

/// A pair drawn by hand from its start pads into two parallel tracks from `positive` and
/// `negative`, both displaced by `along`, the negative end moved further by `nudge`. The positive
/// track lies on the left looking along `along`, so `left` bumps grow away from the pads.
/// Returns the fixture, the two tracks and their ends.
fn drawn_pair(positive: Point, negative: Point, along: (i64, i64), nudge: (i64, i64)) -> (Fixture, [Uuid; 2], [(Point, Point); 2]) {
    let mut f = fixture();
    let [a, b] = start_pads(&f);
    let ends = [
        (positive, p(positive.x_nm + along.0, positive.y_nm + along.1)),
        (negative, p(negative.x_nm + along.0 + nudge.0, negative.y_nm + along.1 + nudge.1)),
    ];
    draw(&mut f, &[a, ends[0].0, ends[0].1]);
    draw(&mut f, &[b, ends[1].0, ends[1].1]);
    let tracks = [segment(&f.s, ends[0].0, ends[0].1), segment(&f.s, ends[1].0, ends[1].1)];
    (f, tracks, ends)
}

/// A pair at 45° down and to the right from about (10, 6) mm, 0.4 mm apart centre to centre
/// (rounded to whole nanometres, 399 999.3 nm), with `nudge` added to the negative track's end.
fn pair_at_45(nudge: (i64, i64)) -> (Fixture, [Uuid; 2], [(Point, Point); 2]) {
    drawn_pair(p(10_141_421, 5_858_579), p(9_858_579, 6_141_421), (8 * MM, 8 * MM), nudge)
}

/// A 45° pair keeps its ends, its gap to the whole nanometre and its skew.
#[test]
fn a_45_degree_pair_keeps_its_gap() {
    let (mut f, tracks, ends) = pair_at_45((0, 0));
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"side":"left"}))).unwrap();
    assert_eq!(reply["tune_pair_length"]["bumps"], 2, "{reply:#}");
    check_tuned(&f.s, &reply, ends, 8);
}

/// A 45° pair whose negative track ends 1.4 nm off parallel, (1, -1) nm from the parallel
/// end, within the parallel tolerance: both paths still leave their ends along their own lines,
/// with no short odd-angle segment at either end.
#[test]
fn a_pair_slightly_off_parallel_leaves_its_ends_along_its_own_lines() {
    let (mut f, tracks, ends) = pair_at_45((1, -1));
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"side":"left"}))).unwrap();
    check_tuned(&f.s, &reply, ends, 8);
}

/// A pair at 30° below the horizontal, whose offset vertices round off the 45° grid, keeps its
/// gap to the whole nanometre: rounding never tilts a segment closer to the other track.
#[test]
fn a_30_degree_pair_keeps_its_gap() {
    let (mut f, tracks, ends) = drawn_pair(p(10_100_000, 5_826_795), p(9_900_000, 6_173_205), (10_392_305, 6 * MM), (0, 0));
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"side":"left"}))).unwrap();
    assert_eq!(reply["tune_pair_length"]["bumps"], 2, "{reply:#}");
    check_tuned(&f.s, &reply, ends, 8);
}

/// A vertical pair: the positive track runs down x = 10.2 mm from y = 5 mm to 17 mm and the
/// negative one down x = 9.8 mm from y = 7 mm, so only 7 to 17 mm is side by side. With
/// `reversed` the negative track is drawn up from y = 15 mm instead, shorter at both ends.
/// Returns the fixture, the two tracks and their ends.
fn vertical_pair(reversed: bool) -> (Fixture, [Uuid; 2], [(Point, Point); 2]) {
    let mut f = fixture();
    let [a, b] = start_pads(&f);
    let positive = (p(10_200_000, a.y_nm), p(10_200_000, 17 * MM));
    draw(&mut f, &[a, positive.0, positive.1]);
    let corner = p(9_800_000, b.y_nm);
    let negative = if reversed {
        draw(&mut f, &[b, corner]);
        let far = p(9_800_000, 15 * MM);
        draw(&mut f, &[far, corner]);
        (far, corner)
    } else {
        let far = p(9_800_000, 17 * MM);
        draw(&mut f, &[b, corner, far]);
        (corner, far)
    };
    let tracks = [segment(&f.s, positive.0, positive.1), segment(&f.s, negative.0, negative.1)];
    (f, tracks, [positive, negative])
}

/// A vertical pair keeps its ends, its gap and its skew; looking down the positive track, its
/// left is +x, away from both fan-ins.
#[test]
fn a_vertical_pair_keeps_its_gap() {
    let (mut f, tracks, ends) = vertical_pair(false);
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":3 * MM,"side":"left"}))).unwrap();
    assert_eq!(reply["tune_pair_length"]["bumps"], 1, "{reply:#}");
    check_tuned(&f.s, &reply, ends, 5);
}

/// A negative track drawn against the positive one and overlapping it only partly: both new
/// paths start and end exactly on their own tracks' ends, each in its own track's order, and
/// keep the gap and skew.
#[test]
fn a_reversed_partly_overlapping_negative_track_keeps_its_ends() {
    let (mut f, tracks, ends) = vertical_pair(true);
    let reply = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":3 * MM,"side":"left"}))).unwrap();
    let report = &reply["tune_pair_length"];
    assert_eq!(report["run"]["length_nm"], 8 * MM, "{report:#}");
    // New segments follow the path in order, so the negative path's first segment leaves the
    // track's own start (its far end, at y = 15 mm) and none returns to it.
    let negative = segments(&f.s, &report["replace_track_path"]["runs"][1]["added"]);
    assert!(negative.iter().any(|(a, _)| *a == ends[1].0) && negative.iter().all(|(_, b)| *b != ends[1].0), "{negative:?}");
    check_tuned(&f.s, &reply, ends, 5);
}

/// Apply `params`, which asks for round bumps, and check the pair against the straight tracks
/// `original`, positive then negative, each from its start to its end: each new path runs from its
/// track's start to its end with no piece shorter than 1 µm, the board holds the reported arcs, the two
/// paths stay as far apart as the tracks were (to 5 nm), each arc of one track has the pair's
/// distance in radius to the other's around the same center, the length is met within 1 µm and the
/// added skew is at most 10 nm. One undo restores the board. Returns the report.
fn check_round(f: &mut Fixture, params: Value, original: [(Point, Point); 2]) -> Value {
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let held = view(&f.s).arc_tracks().len();
    let report = tune(&mut f.s, params).unwrap()["tune_pair_length"].take();
    let paths = ["positive", "negative"].map(|role| LanePath {
        points: serde_json::from_value(report[role]["points"].clone()).unwrap(),
        arcs: serde_json::from_value(report[role]["arcs"].clone()).unwrap(),
    });
    assert_eq!(report["corners"], "round");
    assert_eq!(view(&f.s).arc_tracks().len() - held, paths[0].arcs.len() + paths[1].arcs.len());
    for (path, (start, end)) in paths.iter().zip(original) {
        assert_eq!((path.points[0], path.points[path.points.len() - 1]), (start, end));
        assert!(path.points.windows(2).all(|pair| geometry::distance(pair[0], pair[1]) >= 1_000.), "{:?}", path.points);
    }
    let across = PadContour::capsule(original[0].0, original[0].1, 0.).gap(&PadContour::capsule(original[1].0, original[1].1, 0.));
    let apart = closest_approach(&paths[0], &paths[1], f.layer).unwrap();
    assert!(apart >= across.floor() - 1e-6 && apart <= across + 5., "the tracks were {across} nm apart and are now {apart} nm");
    let radii = |path: &LanePath| -> Vec<(Point, f64)> {
        path.arcs.iter().map(|arc| (arc.center, geometry::distance(arc.center, path.points[arc.segment]))).collect()
    };
    let [positive, negative] = [radii(&paths[0]), radii(&paths[1])];
    assert!(positive.len() >= 3 && positive.len() == negative.len());
    for (center, radius) in positive {
        let paired =
            negative.iter().any(|(other, second)| geometry::distance(center, *other) <= 5. && ((radius - second).abs() - across).abs() <= 8.);
        assert!(paired, "no arc of the negative track goes around {center:?} with {radius} nm: {negative:?}");
    }
    assert!(report["error_nm"].as_i64().unwrap().abs() <= 1_000, "{report:#}");
    assert!(report["skew_added_nm"].as_i64().unwrap().abs() <= 10, "{report:#}");
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(f.s.snapshot().unwrap()).unwrap(), before);
    report
}

/// Round bumps on a pair keep the gap, the skew and both ends in every direction, on both sides,
/// where the negative track runs the other way, and for waves lower than a half circle.
#[test]
fn round_bumps_keep_a_pairs_gap_around_every_arc() {
    let straight = [(p(7 * MM, 5_800_000), p(23 * MM, 5_800_000)), (p(7 * MM, 6_200_000), p(23 * MM, 6_200_000))];
    let round = |f: &Fixture, tracks, extra: Value| {
        let mut params = tuning(f.pair, tracks, json!({"corners":"round","add_length_nm":3 * MM}));
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        params
    };
    let (mut f, tracks) = routed();
    let measured = lengths(&f.s, f.pair);
    let params = round(&f, tracks, json!({}));
    let report = check_round(&mut f, params, straight);
    // Two widths and the gap, and three widths of spacing, across the centerline's half circle.
    assert_eq!((&report["radius_nm"], &report["chamfer_nm"]), (&json!(600_000), &Value::Null));
    let params = round(&f, tracks, json!({"side":"both","layout":"packed"}));
    check_round(&mut f, params, straight);
    let params = round(&f, tracks, json!({"add_length_nm":200_000,"amplitude_max_nm":500_000}));
    let low = check_round(&mut f, params, straight);
    assert!(low["amplitude_nm"]["max"].as_i64().unwrap() <= 500_000);

    let params = round(&f, tracks, json!({}));
    tune(&mut f.s, params).unwrap();
    let after = lengths(&f.s, f.pair);
    for (before, after) in [(measured.0, after.0), (measured.1, after.1), (measured.2, after.2)] {
        assert!((after - before - 3 * MM).abs() <= 1_000, "{before} nm became {after} nm");
    }

    let slanted = drawn_pair(p(10_100_000, 5_826_795), p(9_900_000, 6_173_205), (10_392_305, 6 * MM), (0, 0));
    for (mut f, tracks, ends) in [pair_at_45((0, 0)), slanted, vertical_pair(false), vertical_pair(true)] {
        let params = round(&f, tracks, json!({"side":"left"}));
        check_round(&mut f, params, ends);
    }
}

/// Round bumps take their radius from the spacing, so a corner cut beside them is refused, and a bump
/// that would come within clearance of other copper is refused as a chamfered one is.
#[test]
fn round_bumps_on_a_pair_are_refused_like_chamfered_ones() {
    let (mut f, tracks) = routed();
    draw(&mut f, &[p(15 * MM, 6_800_000), p(15 * MM, 12 * MM)]);
    let revision = f.s.revision();
    let asked = |extra: Value| {
        let mut params = tuning(f.pair, tracks, json!({"corners":"round","add_length_nm":2_200_000,"layout":"packed"}));
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        params
    };
    let (cut, blocked) = (asked(json!({"chamfer_nm":50_000})), asked(json!({})));
    assert!(tune(&mut f.s, cut).unwrap_err().to_string().contains("chamfer_nm goes with corners chamfer"));
    assert!(tune(&mut f.s, blocked).unwrap_err().to_string().contains("clearance"));
    assert_eq!(f.s.revision(), revision);
}

/// The pair tuning job stepped with a small budget, as the live editor's worker steps it, takes
/// several steps, leaves the session untouched until publication and publishes the same report
/// as the direct command, in one undo step.
#[test]
fn a_small_budget_job_reports_as_the_direct_command() {
    let (mut f, tracks) = routed();
    let snapshot = f.s.snapshot().unwrap();
    let mut params = tuning(f.pair, tracks, json!({"add_length_nm":5 * MM}));
    params["expected_revision"] = json!(f.s.revision());
    let mut job = f.s.prepare_copper_edit(TUNE_PAIR_LENGTH, &params).unwrap();
    let mut steps = 1;
    while !job.step(16) {
        steps += 1;
        assert!(steps < 1_000_000, "the job finishes");
    }
    assert!(steps > 2, "a small budget yields between steps; {steps} steps");
    assert!(std::sync::Arc::ptr_eq(&snapshot, &f.s.snapshot().unwrap()), "preparation is read-only");
    let (revision, report) = f.s.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let mut stepped = report.unwrap();
    assert_eq!(stepped["revision"], revision);
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert!(std::sync::Arc::ptr_eq(&snapshot, &f.s.snapshot().unwrap()), "one Undo restores both tracks");
    let mut direct = tune(&mut f.s, tuning(f.pair, tracks, json!({"add_length_nm":5 * MM}))).unwrap();
    let removed = |reply: &Value| [0, 1].map(|i| reply["tune_pair_length"]["replace_track_path"]["runs"][i]["removed"].clone());
    assert_eq!(removed(&stepped), removed(&direct));
    for reply in [&mut stepped, &mut direct] {
        reply["tune_pair_length"].as_object_mut().unwrap().remove("replace_track_path");
    }
    assert_eq!(stepped["tune_pair_length"], direct["tune_pair_length"]);
}

/// A side-by-side stretch too short for one bump is refused under that name: with a 6 mm
/// spacing one bump needs more than the 16 mm the two tracks share. The board is unchanged.
#[test]
fn a_stretch_too_short_for_a_bump_is_named_as_the_side_by_side_stretch() {
    let (mut f, tracks) = routed();
    let revision = f.s.revision();
    let params = tuning(f.pair, tracks, json!({"add_length_nm":5 * MM,"spacing_nm":6 * MM,"amplitude_max_nm":20 * MM}));
    let error = tune(&mut f.s, params).unwrap_err().to_string();
    assert!(error.contains("the side-by-side stretch of the two tracks is 16000000 nm long; one bump needs"), "{error}");
    assert!(!error.contains("segment"), "{error}");
    assert_eq!(f.s.revision(), revision);
}

/// The coupled-gap limit the canvas tool shares: four track widths, never under 1 mm.
#[test]
fn the_widest_coupled_gap_is_four_widths_or_one_millimetre() {
    assert_eq!(widest_coupled_gap_nm(200_000), 1_000_000);
    assert_eq!(widest_coupled_gap_nm(500_000), 2_000_000);
    assert_eq!(widest_coupled_gap_nm(0), 1_000_000);
}

/// The gap clients use to pick a pair's tracks is the command's own: the mean offset of the
/// negative track's ends from the positive track's line less the width, and `None` exactly where
/// [`coupled_run`] refuses, touching tracks and a gap just over the widest coupled one included.
#[test]
fn the_coupled_gap_matches_the_runs_the_command_accepts() {
    let positive = track(1, 200_000, p(0, 0), p(10 * MM, 0));
    assert_eq!(coupled_gap_nm(&positive, &track(1, 200_000, p(10 * MM, 500_000), p(0, 500_000))), Some(300_000.));
    assert_eq!(coupled_gap_nm(&positive, &track(1, 200_000, p(0, -1_200_000), p(10 * MM, -1_200_000))), Some(1_000_000.));
    // Within the 2 nm parallel tolerance the gap is taken from the mean of both ends.
    assert_eq!(coupled_gap_nm(&positive, &track(1, 200_000, p(0, 400_000), p(10 * MM, 400_002))), Some(200_001.));
    for refused in [
        track(1, 200_000, p(0, 200_000), p(10 * MM, 200_000)),
        track(1, 200_000, p(0, 100_000), p(10 * MM, 100_000)),
        track(1, 200_000, p(0, 1_200_001), p(10 * MM, 1_200_001)),
        track(1, 200_000, p(0, 400_000), p(10 * MM, 403_000)),
        track(2, 200_000, p(0, 400_000), p(10 * MM, 400_000)),
        track(1, 200_000, p(11 * MM, 400_000), p(20 * MM, 400_000)),
    ] {
        assert!(!run_refusal(&positive, &refused).is_empty());
        assert_eq!(coupled_gap_nm(&positive, &refused), None, "{refused:?}");
    }
}
