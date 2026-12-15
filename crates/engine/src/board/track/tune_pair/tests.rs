//! `pcb.tune_pair_length` through the shared command path, on the differential pair the pair
//! router's fixture saves and routes. Every part, net, pair, track and group enters through the
//! ordinary commands.
use super::*;
use crate::{
    SET_COPPER_LOCKED, SET_FOOTPRINT_TRANSFORM,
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

/// Adding a length meanders both tracks in one undo step: each side and the pair's mean grow by
/// the request within 1 µm, the skew stays within 1 µm of what it was, the two new tracks keep
/// the 0.2 mm gap everywhere, and one Undo restores both straight segments byte for byte.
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
    assert!(report["skew_added_nm"].as_i64().unwrap().abs() <= 1_000, "a symmetric bump adds no skew: {report:#}");
    assert_eq!(report["length"], Value::Null, "an added length measures nothing");
    let runs = &report["replace_track_path"]["runs"];
    assert_eq!((runs[0]["removed"].clone(), runs[1]["removed"].clone()), (json!([tracks[0]]), json!([tracks[1]])));

    let (mean_after, positive_after, negative_after) = lengths(&f.s, f.pair);
    for (side, grown) in [("mean", mean_after - mean), ("positive", positive_after - positive), ("negative", negative_after - negative)] {
        assert!((grown - 5 * MM).abs() <= 1_000, "{side} grew {grown} nm");
    }
    assert!(((positive_after - negative_after) - (positive - negative)).abs() <= 1_000, "the skew is kept");

    // Every new positive segment keeps the gap to every new negative segment, edge to edge.
    let half = 100_000.;
    let (new_positive, new_negative) = (segments(&f.s, &runs[0]["added"]), segments(&f.s, &runs[1]["added"]));
    let gap = new_positive
        .iter()
        .flat_map(|a| new_negative.iter().map(move |b| PadContour::capsule(a.0, a.1, half).gap(&PadContour::capsule(b.0, b.1, half))))
        .fold(f64::INFINITY, f64::min);
    assert!((199_999.5..200_004.).contains(&gap), "the closest approach is {gap} nm");
    assert!(new_positive.iter().chain(&new_negative).all(|(a, b)| a.y_nm >= 5_800_000 && b.y_nm >= 5_800_000), "bumps grow toward +y");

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
    assert!(error.to_string().contains("is not the pair being tuned"), "{error}");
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
    // The negative fan-in: a 45° leg from its pad, then a short straight leg into the run.
    let fan = |s: &Session, a: Point, b: Point| view(s).tracks().iter().find(|t| (t.start, t.end) == (a, b)).unwrap().id;
    let diagonal = fan(&f.s, p(5_525_000, 7 * MM), p(6_325_000, 6_200_000));
    let straight = fan(&f.s, p(6_325_000, 6_200_000), p(7 * MM, 6_200_000));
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
