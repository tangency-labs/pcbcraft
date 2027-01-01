//! Choosing test points on the routed three-resistor fixture: two-pad surface parts on the top.
use super::*;
use crate::{
    ADD_VIA, SET_TEST_POINT, SET_VIA_PROTECTION,
    board::{
        test_points::ProbeFaces,
        track::tests::{routed_fixture, view},
    },
};

/// The parameters of a permissive request: nothing but solder mask and parts can refuse.
fn request(session: &Session, purpose: &str, side: &str, extra: Value) -> Value {
    let mut params = json!({"purpose":purpose,"side":side,"spacing_nm":100_000,"land_nm":100_000,"expected_revision":session.revision()});
    params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    params
}

/// Run a request and return its `test_points` report.
fn choose(session: &mut Session, purpose: &str, side: &str, extra: Value) -> Value {
    let params = request(session, purpose, side, extra);
    session.execute(CHOOSE_TEST_POINTS, &params).unwrap()["test_points"].take()
}

/// Every mark on the board as `(purpose and faces, centre)` in board order.
fn marks(session: &Session) -> Vec<(Flags, Point)> {
    let board = view(session);
    let pads = board.footprints().flat_map(|footprint| {
        let marked = board.placement(&footprint.id).unwrap().test_points.clone();
        footprint.pads.into_iter().filter_map(move |pad| Some((*marked.get(pad.number.as_str())?, pad.center)))
    });
    let vias = board.vias().iter().filter(|via| !via.test_points.is_empty()).map(|via| (via.test_points, via.at));
    pads.chain(vias).collect()
}

/// Add an open via at `at` on the net of the copper there.
fn open_via(session: &mut Session, at: Point) -> uuid::Uuid {
    let before: Vec<_> = view(session).vias().iter().map(|via| via.id).collect();
    session.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    let via = view(session).vias().iter().find(|via| !before.contains(&via.id)).unwrap().id;
    let board = view(session).target.board;
    session.apply(SET_VIA_PROTECTION, &json!({"board":board,"vias":[via],"protection":"open","expected_revision":session.revision()})).unwrap();
    via
}

/// A budget of `steps` comparisons for the pick of several nets.
fn work(steps: u64) -> Work {
    Work::new(steps, Phase::Pick, 2, 1)
}

/// The center and net name of the first pad on a net with several pads.
fn shared_pad(session: &Session) -> (Point, String) {
    let names = covered(view(session), &json!({})).unwrap();
    let (member, name) = names.iter().next().unwrap();
    let pad = view(session).footprints().flat_map(|footprint| footprint.pads).find(|pad| pad.net_membership == Some(*member)).unwrap();
    (pad.center, name.clone())
}

/// A bare board has no parts in the way: each net with two or more pads gets one pad, in one
/// undo step, and a second run changes nothing.
#[test]
fn every_connected_net_gets_one_point_and_a_second_run_adds_none() {
    let mut session = routed_fixture();
    let names = covered(view(&session), &json!({})).unwrap();
    assert!(names.len() >= 2, "{names:?}");
    let before = session.revision();

    let report = choose(&mut session, "fabrication", "top", json!({}));
    assert_eq!(report["added"].as_array().unwrap().len(), names.len(), "{report:#}");
    assert_eq!((&report["kept"], &report["short"]), (&json!(0), &json!([])), "{report:#}");
    assert_eq!(session.revision(), before + 1);
    let chosen = marks(&session);
    assert_eq!(chosen.len(), names.len());
    assert!(chosen.iter().all(|(flags, _)| *flags == Flags { assembly: None, fabrication: Some(Sides::Top) }), "{chosen:?}");

    let per_net = |report: &Value, kept: usize, added: usize| {
        let rows = report["marked"].as_array().unwrap();
        assert!(rows.len() == names.len() && rows.iter().all(|row| row["kept"] == json!(kept) && row["added"] == json!(added)), "{report:#}");
    };
    per_net(&report, 0, 1);

    let again = choose(&mut session, "fabrication", "top", json!({}));
    assert_eq!((&again["kept"], &again["added"], &again["short"]), (&json!(names.len()), &json!([]), &json!([])), "{again:#}");
    per_net(&again, 1, 0);
    assert_eq!(session.revision(), before + 1);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(marks(&session).is_empty());
}

/// A preview reports the same points as the edit and leaves the board alone.
#[test]
fn a_dry_run_reports_the_choice_without_an_edit() {
    let mut session = routed_fixture();
    let params = request(&session, "fabrication", "top", json!({"dry_run":true}));
    let preview = session.execute(CHOOSE_TEST_POINTS, &params).unwrap();
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["revision"], json!(session.revision()));
    assert!(marks(&session).is_empty());
    assert_eq!(choose(&mut session, "fabrication", "top", json!({})), preview["test_points"]);
}

/// Surface pads sit under their own parts on an assembled board, and have no copper on the other
/// side, so each net is listed with that reason. An open via serves from the bottom.
#[test]
fn an_assembled_board_is_probed_through_vias_and_lists_the_rest() {
    let mut session = routed_fixture();
    let top = choose(&mut session, "assembly", "top", json!({}));
    assert_eq!(top["added"], json!([]), "{top:#}");
    assert!(top["short"].as_array().unwrap().iter().all(|net| net["refused"][0]["reason"] == "under_own_part"), "{top:#}");

    let (at, name) = shared_pad(&session);
    let via = open_via(&mut session, at);
    let bottom = choose(&mut session, "assembly", "bottom", json!({}));
    assert_eq!(bottom["added"].as_array().unwrap().len(), 1, "{bottom:#}");
    assert_eq!(bottom["added"][0]["target"], json!({"kind":"via","via":via}));
    assert_eq!(bottom["added"][0]["net"], json!(name));
    assert!(bottom["short"].as_array().unwrap().iter().all(|net| net["net"] != json!(name) && net["refused"][0]["reason"] == "covered"));

    // The mark on the bottom counts when the top is filled in afterwards.
    let rest = choose(&mut session, "assembly", "top", json!({"nets":[name]}));
    assert_eq!((&rest["kept"], &rest["added"], &rest["short"]), (&json!(1), &json!([]), &json!([])), "{rest:#}");
}

/// A kept mark whose mask opening was moved off its copper leaves nothing to probe, so it does
/// not count and its net gets another point.
#[test]
fn a_mark_whose_mask_opening_misses_the_copper_does_not_count() {
    use crate::board::{
        definition::PadShape,
        padstack::{LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let mut session = routed_fixture();
    let names = covered(view(&session), &json!({})).unwrap();
    choose(&mut session, "fabrication", "top", json!({}));
    let (footprint, number) = view(&session)
        .footprints()
        .find_map(|footprint| {
            let marked = view(&session).placement(&footprint.id)?.test_points.keys().next()?.to_string();
            Some((footprint.id, marked))
        })
        .unwrap();
    let mut properties = view(&session).pad_properties(&footprint, &number).unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: 100_000, height_nm: 100_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
    let aside = OffsetLand { geometry, offset: Point { x_nm: 3_000_000, y_nm: 0 } };
    properties.pad_stack = Some(Box::new(PadStack { mounting_mask: Some(LayerFeature::Shape { land: aside }), ..PadStack::default() }));
    session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":number,"properties":properties,"expected_revision":session.revision()}))
        .unwrap();

    let again = choose(&mut session, "fabrication", "top", json!({"dry_run":true}));
    assert_eq!(again["kept"], json!(names.len() - 1), "{again:#}");
    assert_eq!(again["added"].as_array().unwrap().len(), 1, "{again:#}");
}

/// A tented via, a land smaller than the probe and a point off the edge limit are all refused,
/// each under its own reason.
#[test]
fn mask_land_and_edge_limits_name_their_reason() {
    let mut session = routed_fixture();
    let (at, name) = shared_pad(&session);
    let via = open_via(&mut session, at);
    let only = |session: &mut Session, extra: Value| {
        let mut extra = extra;
        extra["nets"] = json!([name]);
        extra["dry_run"] = json!(true);
        choose(session, "fabrication", "bottom", extra)
    };
    assert_eq!(only(&mut session, json!({}))["added"][0]["land_nm"], 600_000);
    let small = only(&mut session, json!({"land_nm":600_001}));
    assert!(small["short"][0]["refused"].as_array().unwrap().contains(&json!({"reason":"land_too_small","count":1})), "{small:#}");

    let board = view(&session).target.board;
    session.apply(SET_VIA_PROTECTION, &json!({"board":board,"vias":[via],"protection":"tented","expected_revision":session.revision()})).unwrap();
    let tented = only(&mut session, json!({}));
    assert_eq!(tented["short"][0]["refused"][0]["reason"], "covered", "{tented:#}");
    assert_eq!(tented["short"][0]["refused"].as_array().unwrap().len(), 1, "{tented:#}");
}

/// No two points on a face are closer than the spacing, counting marks on nets outside the
/// request, and the nets that lose out say so.
#[test]
fn the_spacing_holds_between_every_pair_and_to_existing_marks() {
    let mut session = routed_fixture();
    let (at, name) = shared_pad(&session);
    let pad = view(&session)
        .footprints()
        .find_map(|footprint| {
            footprint.pads.iter().find(|pad| pad.center == at).map(|pad| json!({"kind":"pad","footprint":footprint.id,"pad":pad.number}))
        })
        .unwrap();
    let board = view(&session).target.board;
    session
        .apply(SET_TEST_POINT, &json!({"board":board,"target":pad,"purpose":"fabrication","sides":"top","expected_revision":session.revision()}))
        .unwrap();
    let spacing = 5_000_000;
    let report = choose(&mut session, "fabrication", "top", json!({"spacing_nm":spacing,"per_net":3}));
    let points: Vec<Point> = marks(&session).into_iter().map(|(_, at)| at).collect();
    assert!(points.contains(&at) && points.len() >= 2, "{report:#}");
    for (index, a) in points.iter().enumerate() {
        assert!(points[..index].iter().all(|b| !too_close(*a, *b, spacing)), "{points:?}");
    }
    let short = report["short"].as_array().unwrap();
    assert!(short.iter().any(|net| net["refused"].as_array().unwrap().iter().any(|why| why["reason"] == "near_test_point")), "{report:#}");

    // A request no other point can satisfy keeps what is there.
    let kept =
        report["kept"].as_u64().unwrap() + report["added"].as_array().unwrap().iter().filter(|point| point["net"] == json!(name)).count() as u64;
    let far = choose(&mut session, "fabrication", "top", json!({"spacing_nm":100_000_000,"nets":[name],"per_net":100}));
    assert_eq!((&far["kept"], &far["added"]), (&json!(kept), &json!([])), "{far:#}");
}

/// A net whose only candidate is taken moves the blocking pick to another pad of its own net.
#[test]
fn a_blocked_net_moves_the_pick_in_its_way() {
    let point = |x_nm| Point { x_nm, y_nm: 0 };
    let candidate = |x_nm| Candidate { target: Target::Via(uuid::Uuid::from_u128(x_nm as u128 + 1)), at: point(x_nm), rank: Rank::Via, land_nm: 1 };
    let net = |points: &[i64]| Net { candidates: points.iter().map(|x| candidate(*x)).collect(), ..Net::default() };
    let survey = Survey { nets: BTreeMap::from([(1, net(&[0, 100])), (2, net(&[5, 6]))]), occupied: vec![] };
    let request = Request { purpose: Purpose::Assembly, side: Side::Front, per_net: 1, spacing_nm: 10, land_nm: 0, part_nm: 0, edge_nm: 0 };
    let picks = survey.pick(&[1, 2], &request, &work(MAX_WORK)).unwrap();
    let chosen: BTreeSet<(usize, i64)> = picks.iter().map(|pick| (pick.net, survey.candidate(*pick).unwrap().at.x_nm)).collect();
    assert_eq!(chosen, BTreeSet::from([(1, 100), (2, 5)]));

    // With nowhere to move to, the first net keeps its point and the second goes without.
    let survey = Survey { nets: BTreeMap::from([(1, net(&[0])), (2, net(&[5]))]), occupied: vec![] };
    assert_eq!(survey.pick(&[1, 2], &request, &work(MAX_WORK)).unwrap().len(), 1);
}

/// A pick that moves can free a place for a net that had to go without, so that net is tried
/// again and a second request finds nothing to add.
#[test]
fn a_moved_pick_makes_room_for_a_net_that_went_without() {
    let net = |points: &[(i64, i64)]| Net {
        candidates: points
            .iter()
            .map(|&(x_nm, y_nm)| Candidate {
                target: Target::Via(uuid::Uuid::from_u128((x_nm * 1_000 + y_nm + 1) as u128)),
                at: Point { x_nm, y_nm },
                rank: Rank::Via,
                land_nm: 1,
            })
            .collect(),
        ..Net::default()
    };
    let nets = || BTreeMap::from([(1, net(&[(10, 10), (20, 0), (0, 0)])), (2, net(&[(11, 10), (40, 10), (0, 20)]))]);
    let request = Request { purpose: Purpose::Assembly, side: Side::Front, per_net: 2, spacing_nm: 20, land_nm: 0, part_nm: 0, edge_nm: 0 };
    let survey = Survey { nets: nets(), occupied: vec![] };
    let picks = survey.pick(&[1, 2], &request, &work(MAX_WORK)).unwrap();
    let places: Vec<Point> = picks.iter().map(|pick| survey.candidate(*pick).unwrap().at).collect();
    assert_eq!(picks.iter().filter(|pick| pick.net == 1).count(), 2, "{places:?}");
    assert_eq!(picks.len(), 4);
    assert!(places.iter().enumerate().all(|(index, at)| places[..index].iter().all(|other| !too_close(*at, *other, 20))));
    let marked = Survey { nets: nets(), occupied: places };
    assert!(marked.pick(&[1, 2], &request, &work(MAX_WORK)).unwrap().is_empty());
}

/// A connector can have more nets than a fan-out filter takes, and the form names all of them.
#[test]
fn many_nets_can_be_named() {
    let mut session = routed_fixture();
    let nets: Vec<_> = (0..MAX_NETS).map(|index| format!("N{index}")).collect();
    let params = request(&session, "fabrication", "top", json!({"nets":nets}));
    let error = session.execute(CHOOSE_TEST_POINTS, &params).unwrap_err().to_string();
    assert!(error.contains("no placed pad is on a net named N0"), "{error}");
}

/// A report at the limit passes and a longer one is refused with advice.
#[test]
fn a_report_that_is_too_long_is_refused() {
    let report = json!({"added":[{"net":"SUPPLY"}]});
    let size = report.to_string().len();
    assert!(check_size(&report, size).is_ok());
    let error = check_size(&report, size - 1).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(_)) && error.to_string().contains("fewer nets"), "{error}");
}

/// The pick loop counts its comparisons as it goes: the exact number passes, and one fewer stops
/// the choice inside the loop with the advice to name fewer nets.
#[test]
fn the_pick_loop_stops_when_the_work_runs_out() {
    let candidate =
        |x_nm| Candidate { target: Target::Via(uuid::Uuid::from_u128(x_nm as u128 + 1)), at: Point { x_nm, y_nm: 0 }, rank: Rank::Via, land_nm: 1 };
    let net = |points: &[i64]| Net { candidates: points.iter().map(|x| candidate(*x)).collect(), ..Net::default() };
    let survey = Survey { nets: BTreeMap::from([(1, net(&[0, 100])), (2, net(&[5, 6]))]), occupied: vec![] };
    let request = Request { purpose: Purpose::Assembly, side: Side::Front, per_net: 1, spacing_nm: 10, land_nm: 0, part_nm: 0, edge_nm: 0 };
    let budget = work(MAX_WORK);
    let picks = survey.pick(&[1, 2], &request, &budget).unwrap();
    let needed = MAX_WORK - budget.left.get();
    assert!(picks.len() == 2 && needed > 0, "{needed}");
    assert_eq!(survey.pick(&[1, 2], &request, &work(needed)).unwrap().len(), 2);
    let error = survey.pick(&[1, 2], &request, &work(needed - 1)).err().unwrap();
    assert!(matches!(&error, CommandError::CapExceeded(_)) && error.to_string().contains("fewer nets"), "{error}");
}

/// A request over the work bound is refused while the board is surveyed, before anything is
/// marked: the board, its revision and its history stay as they were.
#[test]
fn a_choice_over_the_work_bound_is_refused_before_anything_is_marked() {
    let mut session = routed_fixture();
    let before = session.revision();
    let params = request(&session, "fabrication", "top", json!({}));
    let error = session.choose_test_points_within(&params, 0).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(_)) && error.to_string().contains("fewer nets"), "{error}");
    assert!(marks(&session).is_empty());
    assert_eq!(session.revision(), before);
    assert!(session.choose_test_points_within(&params, MAX_WORK).is_ok());
    assert!(!marks(&session).is_empty());
}

/// The fewest comparisons with which a preview of the request succeeds.
fn needed(session: &mut Session, purpose: &str, side: &str, extra: Value) -> u64 {
    let mut params = request(session, purpose, side, extra);
    params["dry_run"] = json!(true);
    let (mut low, mut high) = (0, MAX_WORK);
    while low < high {
        let middle = (low + high) / 2;
        match session.choose_test_points_within(&params, middle) {
            Ok(_) => high = middle,
            Err(error) => {
                assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
                low = middle + 1;
            }
        }
    }
    high
}

/// The number of placed pads on the net `member`.
fn pads_on(session: &Session, member: usize) -> u64 {
    view(session).footprints().flat_map(|footprint| footprint.pads).filter(|pad| pad.net_membership == Some(member)).count() as u64
}

/// The first two nets with several pads: membership and name.
fn two_nets(session: &Session) -> [(usize, String); 2] {
    let names = covered(view(session), &json!({})).unwrap();
    let mut nets = names.into_iter();
    [nets.next().unwrap(), nets.next().unwrap()]
}

/// A request for one net surveys only that net's pads and vias, fits a budget the request for
/// every net does not, and chooses the same point for it.
#[test]
fn a_request_for_one_net_pays_only_for_that_net() {
    let mut session = routed_fixture();
    let [(member, name), _] = two_nets(&session);
    let one = needed(&mut session, "fabrication", "top", json!({"nets":[name]}));
    // A bare board has no parts: one comparison per pad, then the pick's pass over the picks and
    // its first candidate.
    assert_eq!(one, pads_on(&session, member) + 2);
    let mut every = request(&session, "fabrication", "top", json!({"dry_run":true}));
    assert!(matches!(session.choose_test_points_within(&every, one), Err(CommandError::CapExceeded(_))));
    every["nets"] = json!([name]);
    assert!(session.choose_test_points_within(&every, one).is_ok());

    let all = choose(&mut session, "fabrication", "top", json!({"dry_run":true}));
    let only = choose(&mut session, "fabrication", "top", json!({"nets":[name],"dry_run":true}));
    let theirs: Vec<&Value> = all["added"].as_array().unwrap().iter().filter(|point| point["net"] == json!(name)).collect();
    assert_eq!(only["added"], json!(theirs), "{all:#}");
}

/// A request for one net keeps the spacing to marks on other nets, on pads and on vias.
#[test]
fn a_request_for_one_net_keeps_clear_of_marks_on_other_nets() {
    let mut session = routed_fixture();
    let [(_, name), (other, _)] = two_nets(&session);
    let (footprint, number, at) = view(&session)
        .footprints()
        .find_map(|footprint| {
            let pad = footprint.pads.iter().find(|pad| pad.net_membership == Some(other))?;
            Some((footprint.id.clone(), pad.number.clone(), pad.center))
        })
        .unwrap();
    let board = view(&session).target.board;
    let crowded = |session: &mut Session| {
        let report = choose(session, "fabrication", "top", json!({"nets":[name],"spacing_nm":100_000_000,"dry_run":true}));
        assert_eq!(report["added"], json!([]), "{report:#}");
        assert!(report["short"][0]["refused"].as_array().unwrap().iter().any(|why| why["reason"] == "near_test_point"), "{report:#}");
    };
    let pad = json!({"kind":"pad","footprint":footprint,"pad":number});
    session
        .apply(SET_TEST_POINT, &json!({"board":board,"target":pad,"purpose":"fabrication","sides":"top","expected_revision":session.revision()}))
        .unwrap();
    crowded(&mut session);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(marks(&session).is_empty());

    let via = json!({"kind":"via","via":open_via(&mut session, at)});
    session
        .apply(SET_TEST_POINT, &json!({"board":board,"target":via,"purpose":"fabrication","sides":"top","expected_revision":session.revision()}))
        .unwrap();
    crowded(&mut session);
}

/// On an assembled board a pad under its own part and a land too small for the probe cost one
/// comparison each; only a pad or via measured against the parts pays for every part, and parts
/// on other nets still refuse it.
#[test]
fn only_a_candidate_measured_against_the_parts_pays_for_them() {
    let mut session = routed_fixture();
    let [(member, name), _] = two_nets(&session);
    let at = view(&session).footprints().flat_map(|footprint| footprint.pads).find(|pad| pad.net_membership == Some(member)).unwrap().center;
    let parts = Request::parse(&request(&session, "assembly", "top", json!({}))).unwrap().parts(view(&session)).len() as u64;
    assert!(parts > 1, "{parts}");
    let pads = pads_on(&session, member);
    // Each pad is under its own part, and the pick passes once over no picks.
    assert_eq!(needed(&mut session, "assembly", "top", json!({"nets":[name]})), pads + 1);

    open_via(&mut session, at);
    assert_eq!(needed(&mut session, "assembly", "top", json!({"nets":[name],"land_nm":600_001})), pads + 1 + 1);
    let report = choose(&mut session, "assembly", "top", json!({"nets":[name],"dry_run":true}));
    assert!(report["short"][0]["refused"].as_array().unwrap().contains(&json!({"reason":"near_part","count":1})), "{report:#}");
    assert_eq!(needed(&mut session, "assembly", "top", json!({"nets":[name]})), pads + 1 + parts + 1);
}

/// Unknown nets, missing limits and stale revisions are refused before anything changes.
#[test]
fn malformed_requests_are_refused() {
    let mut session = routed_fixture();
    let before = session.revision();
    for (field, value) in [
        ("nets", json!(["NO SUCH NET"])),
        ("nets", json!([])),
        ("nets", json!((0..=MAX_NETS).map(|index| format!("N{index}")).collect::<Vec<_>>())),
        ("side", json!("both")),
        ("purpose", json!("probe")),
        ("spacing_nm", json!(-1)),
        ("per_net", json!(0)),
        ("per_net", json!(101)),
        ("expected_revision", json!(before + 1)),
    ] {
        let mut params = request(&session, "fabrication", "top", json!({}));
        params[field] = value.clone();
        assert!(session.execute(CHOOSE_TEST_POINTS, &params).is_err(), "{field} = {value}");
    }
    let mut params = request(&session, "fabrication", "top", json!({}));
    params.as_object_mut().unwrap().remove("land_nm");
    assert!(session.execute(CHOOSE_TEST_POINTS, &params).is_err());
    assert_eq!(session.revision(), before);
}

/// A surface pad is open on its part's face only; a via is open where its protection says so.
#[test]
fn probe_faces_follow_copper_and_solder_mask() {
    let mut session = routed_fixture();
    let (at, _) = shared_pad(&session);
    let via = open_via(&mut session, at);
    let target = {
        let board = view(&session);
        let footprint = board.footprints().next().unwrap();
        let surface = ProbeFaces { copper: [true, false], open: [true, false] };
        assert_eq!(board.pad_probe_faces(&footprint, &footprint.pads[0].number), surface);
        assert!(board.pad_test_points(&footprint.id).is_none());
        board.target.board
    };
    let faces = |session: &Session| {
        let board = view(session);
        board.via_probe_faces(board.vias().iter().find(|item| item.id == via).unwrap())
    };
    assert_eq!(faces(&session), ProbeFaces { copper: [true; 2], open: [true; 2] });
    let tent = json!({"board":target,"vias":[via],"protection":"tented_top","expected_revision":session.revision()});
    session.apply(SET_VIA_PROTECTION, &tent).unwrap();
    assert_eq!(faces(&session), ProbeFaces { copper: [true; 2], open: [false, true] });
}

/// The refusal text of a preview of `extra` that gets `budget` comparisons.
fn refusal(session: &mut Session, extra: Value, budget: u64) -> String {
    let mut params = request(session, "fabrication", "top", extra);
    params["dry_run"] = json!(true);
    let error = session.choose_test_points_within(&params, budget).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(_)), "{error}");
    error.to_string()
}

/// A survey of several nets that runs out of work says that fewer nets can help and that fewer
/// points cannot: the survey does not depend on `per_net`.
#[test]
fn a_survey_over_the_bound_on_several_nets_advises_fewer_nets_only() {
    let mut session = routed_fixture();
    let text = refusal(&mut session, json!({}), 0);
    assert!(text.contains("Name fewer nets in `nets`") && text.contains("`per_net` does not help"), "{text}");
    assert!(!text.contains("pcb.set_test_point"), "{text}");
}

/// A survey of one net that runs out of work cannot be made smaller: the refusal says that the
/// automatic choice is not available for the net and that single marks still work.
#[test]
fn a_survey_over_the_bound_on_one_net_says_the_automatic_choice_is_unavailable() {
    let mut session = routed_fixture();
    let [(_, name), _] = two_nets(&session);
    let text = refusal(&mut session, json!({"nets":[name]}), 0);
    assert!(
        text.contains("not available for this net") && text.contains("`per_net` does not help") && text.contains("`pcb.set_test_point`"),
        "{text}"
    );
    assert!(!text.contains("fewer nets"), "{text}");
}

/// The three-resistor fixture before its second connection: one net has two or more pads, so
/// a request without `nets` covers one net.
fn one_net_board() -> Session {
    let mut session = crate::board::ratsnest::tests::fixture();
    let setup = json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()});
    session.apply(crate::INITIALIZE_BOARD_SETUP, &setup).unwrap();
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    session
}

/// The remedy of the refusal a dry run with `budget` comparisons gets.
fn remedy(session: &mut Session, extra: Value, budget: u64) -> Option<Remedy> {
    let mut params = request(session, "fabrication", "top", extra);
    params["dry_run"] = json!(true);
    Remedy::of(&session.choose_test_points_within(&params, budget).unwrap_err())
}

/// A caller reads from the refusal what still makes the request smaller: fewer nets only when
/// the command resolved several, fewer points only when the pick ran out after its first round
/// with more than one point per net. Every `per_net` needs that first round, so a refusal in it
/// offers no fewer points. A request without `nets` on a board with one connected
/// net is a request for one net, so nothing narrows its survey. Other errors have no remedy.
#[test]
fn the_remedy_of_a_refusal_follows_the_resolved_nets_and_the_step() {
    let mut session = routed_fixture();
    let [(member, name), _] = two_nets(&session);
    assert_eq!(remedy(&mut session, json!({}), 0), Some(Remedy { fewer_nets: true, fewer_points: false }));
    assert_eq!(remedy(&mut session, json!({"nets":[name]}), 0), Some(Remedy { fewer_nets: false, fewer_points: false }));
    let surveyed = pads_on(&session, member);
    // Nothing is left for the first point of the net, which every `per_net` needs.
    assert_eq!(remedy(&mut session, json!({"nets":[name],"per_net":2}), surveyed), Some(Remedy { fewer_nets: false, fewer_points: false }));
    assert_eq!(remedy(&mut session, json!({"nets":[name]}), surveyed), Some(Remedy { fewer_nets: false, fewer_points: false }));
    let second = needed(&mut session, "fabrication", "top", json!({"nets":[name],"per_net":2}));
    assert_eq!(remedy(&mut session, json!({"nets":[name],"per_net":2}), second - 1), Some(Remedy { fewer_nets: false, fewer_points: true }));
    let first = surveyed_all(&session);
    assert_eq!(remedy(&mut session, json!({"per_net":2}), first), Some(Remedy { fewer_nets: true, fewer_points: false }));
    let every = needed(&mut session, "fabrication", "top", json!({"per_net":2}));
    assert_eq!(remedy(&mut session, json!({"per_net":2}), every - 1), Some(Remedy { fewer_nets: true, fewer_points: true }));
    let every = needed(&mut session, "fabrication", "top", json!({}));
    assert_eq!(remedy(&mut session, json!({}), every - 1), Some(Remedy { fewer_nets: true, fewer_points: false }));

    let mut alone = one_net_board();
    assert_eq!(covered(view(&alone), &json!({})).unwrap().len(), 1);
    let text = refusal(&mut alone, json!({}), 0);
    assert!(text.contains("not available for this net") && !text.contains("fewer nets"), "{text}");
    assert_eq!(remedy(&mut alone, json!({}), 0), Some(Remedy { fewer_nets: false, fewer_points: false }));
    let fits = needed(&mut alone, "fabrication", "top", json!({"per_net":2}));
    assert_eq!(remedy(&mut alone, json!({"per_net":2}), fits - 1), Some(Remedy { fewer_nets: false, fewer_points: true }));
    let fits = needed(&mut alone, "fabrication", "top", json!({}));
    assert_eq!(remedy(&mut alone, json!({}), fits - 1), Some(Remedy { fewer_nets: false, fewer_points: false }));

    let long = check_size(&json!({"added":[{"net":"SUPPLY"}]}), 1).unwrap_err();
    assert_eq!(Remedy::of(&long), Some(Remedy { fewer_nets: true, fewer_points: false }));
    assert_eq!(Remedy::of(&CommandError::CapExceeded("another limit".into())), None);
    assert_eq!(Remedy::of(&CommandError::InvalidParams(SURVEY_OF_NETS.into())), None);
}

/// A pick that runs out of work advises fewer points only after its first round and only when
/// the request asks for more than one point per net, and fewer nets only when it has more than
/// one. The first round looks for the first point of each net and every `per_net` needs it, so a
/// pick of one net that runs out in it cannot be made smaller: the refusal says that the
/// automatic choice is not available. After that round one point fits the work two did not.
#[test]
fn a_pick_over_the_bound_advises_fewer_points_only_after_the_first_round() {
    let mut session = routed_fixture();
    let [(member, name), _] = two_nets(&session);
    // A bare board has no parts: the survey of one net takes one comparison per pad, so this
    // budget runs out in the first round of the pick.
    let surveyed = pads_on(&session, member);
    let unhelped = "asking for fewer points with `per_net` does not help";
    for extra in [json!({"nets":[name],"per_net":2}), json!({"nets":[name]})] {
        let first = refusal(&mut session, extra, surveyed);
        assert!(first.contains("not available for this net") && first.contains("`pcb.set_test_point`") && first.contains(unhelped), "{first}");
        assert!(!first.contains("fewer nets") && !first.contains("Ask for fewer points"), "{first}");
    }
    let second = needed(&mut session, "fabrication", "top", json!({"nets":[name],"per_net":2}));
    let one = refusal(&mut session, json!({"nets":[name],"per_net":2}), second - 1);
    assert!(one.contains("fewer points with `per_net`") && !one.contains("fewer nets") && !one.contains("does not help"), "{one}");
    // The advice helps: one point for the net fits the work that two did not.
    assert!(needed(&mut session, "fabrication", "top", json!({"nets":[name]})) < second);
    let pads = surveyed_all(&session);
    let first = refusal(&mut session, json!({"per_net":2}), pads);
    assert!(first.contains("fewer nets in `nets`") && first.contains(unhelped), "{first}");
    // The pick spends last, so one comparison under the need of every net runs out there too.
    let every = needed(&mut session, "fabrication", "top", json!({"per_net":2}));
    let all = refusal(&mut session, json!({"per_net":2}), every - 1);
    assert!(all.contains("fewer nets in `nets`") && all.contains("fewer points with `per_net`") && !all.contains("does not help"), "{all}");
    let every = needed(&mut session, "fabrication", "top", json!({}));
    let all = refusal(&mut session, json!({}), every - 1);
    assert!(all.contains("fewer nets in `nets`") && all.contains(unhelped), "{all}");
}

/// The comparisons the survey of every net of a bare board takes: one for each pad.
fn surveyed_all(session: &Session) -> u64 {
    covered(view(session), &json!({})).unwrap().keys().map(|member| pads_on(session, *member)).sum()
}

/// A closed outline is measured edge by edge for each pad that reaches that check, so each of
/// its edges takes [`EDGE_WORK`] comparisons there. One comparison short stops the survey, and
/// the next one lets it end.
#[test]
fn the_outline_scan_takes_work_for_each_pad_that_reaches_it() {
    let mut session = routed_fixture();
    let bare = needed(&mut session, "fabrication", "top", json!({}));
    let pads = surveyed_all(&session);
    crate::board::drc::tests::outline_square(&mut session, -100, -100, 200);
    let scan = pads * 4 * EDGE_WORK as u64;
    assert_eq!(needed(&mut session, "fabrication", "top", json!({})), bare + scan);
    let short = refusal(&mut session, json!({}), pads + scan - 1);
    assert!(short.starts_with("Surveying") && short.contains("Name fewer nets in `nets`"), "{short}");
    assert!(refusal(&mut session, json!({}), pads + scan).starts_with("Choosing"));
}

/// A pad refused before the outline check takes no work for the outline, and neither does an
/// outline that is answered without a scan: one with no closed drawing.
#[test]
fn the_outline_takes_no_work_when_it_is_not_scanned() {
    let mut session = routed_fixture();
    let bare = needed(&mut session, "fabrication", "top", json!({}));
    let small = needed(&mut session, "fabrication", "top", json!({"land_nm":50_000_000}));
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let open = json!({"layer":layer,"points":[{"x_nm":-100_000_000,"y_nm":-100_000_000},{"x_nm":100_000_000,"y_nm":-100_000_000}],
        "closed":false,"expected_revision":session.revision()});
    session.apply(crate::ADD_DRAWING, &open).unwrap();
    assert_eq!(needed(&mut session, "fabrication", "top", json!({})), bare);
    crate::board::drc::tests::outline_square(&mut session, -100, -100, 200);
    assert_eq!(needed(&mut session, "fabrication", "top", json!({"land_nm":50_000_000})), small);
    assert!(needed(&mut session, "fabrication", "top", json!({})) > bare);
}
