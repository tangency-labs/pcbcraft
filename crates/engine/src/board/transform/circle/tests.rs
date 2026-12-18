use super::*;
use crate::{PLACE_FOOTPRINT, PLACE_RESISTOR, error_codes::ErrorCode, persistence::encode_documents};

const MM: i64 = 1_000_000;

/// Run one command at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params)
}

/// A board with `count` resistors in a row, 5 mm apart, and their footprint IDs.
fn board(count: i64) -> (Session, Vec<String>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})).unwrap();
    for index in 0..count {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm":index * 25_400_000,"y_nm":0})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        let params = json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index * 5 * MM,"y_nm":0});
        run(&mut s, PLACE_FOOTPRINT, params).unwrap();
    }
    let ids = s.project().unwrap().board.footprints.iter().map(|footprint| format!("footprint-{}", footprint.id)).collect();
    (s, ids)
}

fn request(ids: &[String]) -> Value {
    json!({"footprints":ids,"center":{"x_nm":50 * MM,"y_nm":50 * MM},"radius_nm":20 * MM})
}

fn with(mut params: Value, extra: Value) -> Value {
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    params
}

fn spots(s: &Session, params: &Value) -> Vec<Spot> {
    s.project().unwrap().circle_spots(params).unwrap()
}

/// The acceptance case: twelve parts sit 30 degrees apart at the radius, each facing outward,
/// in one undo step. The dry run reports the same places and changes nothing.
#[test]
fn twelve_footprints_spread_over_a_full_circle_in_one_undo_step() {
    let (mut s, ids) = board(12);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = with(request(&ids), json!({"facing":"outward"}));
    let preview = run(&mut s, ARRANGE_ON_CIRCLE, with(params.clone(), json!({"dry_run":true}))).unwrap();
    assert_eq!((preview["dry_run"].clone(), s.revision()), (json!(true), revision));

    let applied = run(&mut s, ARRANGE_ON_CIRCLE, params).unwrap();
    assert_eq!(applied["placement"], preview["placement"]);
    assert_eq!(applied["courtyard_overlaps"]["count"], 0);
    assert_eq!(s.revision(), revision + 1);
    let project = s.project().unwrap();
    for (index, id) in ids.iter().enumerate() {
        let footprint = project.board.placement(parse_id(id, "footprint-").unwrap()).unwrap();
        let angle = index as f64 * 30.0;
        let (x, y) = ((footprint.x_nm - 50 * MM) as f64, (50 * MM - footprint.y_nm) as f64);
        assert!((x.hypot(y) - 20.0 * MM as f64).abs() <= 1.0, "{id}");
        assert!((x - 20.0 * MM as f64 * angle.to_radians().cos()).abs() <= 0.5, "{id}");
        assert!((y - 20.0 * MM as f64 * angle.to_radians().sin()).abs() <= 0.5, "{id}");
        assert_eq!(f64::from(footprint.rotation), (angle + 270.0).rem_euclid(360.0), "{id}");
    }
    // Repeating the arrangement moves nothing and adds no history.
    run(&mut s, ARRANGE_ON_CIRCLE, with(request(&ids), json!({"facing":"outward"}))).unwrap();
    assert_eq!(s.revision(), revision + 1);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Start angle, step, direction and facing decide the places. Facing turns the footprint's upper
/// side towards or away from the centre, and an extra turn adds to it.
#[test]
fn step_direction_and_facing_decide_each_place() {
    let (s, ids) = board(3);
    let places = |extra: Value| spots(&s, &with(request(&ids), extra)).into_iter().map(|spot| (spot.angle_mdeg, spot.rotation)).collect::<Vec<_>>();
    assert_eq!(places(json!({})), [(0, 0), (120_000, 0), (240_000, 0)]);
    assert_eq!(places(json!({"start_mdeg":90_000,"step_mdeg":45_500,"facing":"center"})), [(90_000, 180), (135_500, 226), (181_000, 271)]);
    assert_eq!(
        places(json!({"start_mdeg":10_000,"step_mdeg":20_000,"clockwise":true,"facing":"outward","rotation":90})),
        [(10_000, 10), (350_000, 350), (330_000, 330)]
    );
    // The top of the circle is above the centre, where board Y is smaller.
    let top = spots(&s, &with(request(&ids), json!({"start_mdeg":90_000})))[0].at;
    assert_eq!(top, Point { x_nm: 50 * MM, y_nm: 30 * MM });
}

/// Seven parts do not divide a turn evenly: every angle rounds by itself, so the last gap is as
/// wide as the first.
#[test]
fn uneven_spreads_do_not_add_up_rounding() {
    let (s, ids) = board(7);
    let angles: Vec<_> = spots(&s, &request(&ids)).iter().map(|spot| i64::from(spot.angle_mdeg)).collect();
    assert_eq!(angles, [0, 51_429, 102_857, 154_286, 205_714, 257_143, 308_571]);
}

/// Places go by request order, by reference with numbers in numeric order, or by where the
/// parts already lie around the centre.
#[test]
fn footprints_take_their_places_in_the_chosen_order() {
    let (mut s, ids) = board(11);
    let mut reversed = ids.clone();
    reversed.reverse();
    let order = |s: &Session, params: &Value| spots(s, params).iter().map(|spot| format!("footprint-{}", spot.footprint)).collect::<Vec<_>>();
    assert_eq!(order(&s, &request(&reversed)), reversed);
    assert_eq!(order(&s, &with(request(&reversed), json!({"order":"reference"}))), ids, "R2 comes before R10");
    run(&mut s, ARRANGE_ON_CIRCLE, request(&reversed)).unwrap();
    // Still the same ring when the start moves back or forth by less than half a step.
    for start in [0, 15_000, 345_000] {
        assert_eq!(order(&s, &with(request(&ids), json!({"order":"current","start_mdeg":start}))), reversed, "{start}");
    }
    assert_eq!(order(&s, &with(request(&ids), json!({"order":"current","clockwise":true})))[..2], [reversed[0].clone(), reversed[10].clone()]);
}

/// An arrangement with a step of more than half a turn keeps its order when it is made again.
#[test]
fn a_wide_step_keeps_its_order() {
    let (mut s, ids) = board(2);
    let wide = |order: &str| with(request(&ids), json!({"order":order,"step_mdeg":270_000}));
    run(&mut s, ARRANGE_ON_CIRCLE, wide("given")).unwrap();
    let revision = s.revision();
    run(&mut s, ARRANGE_ON_CIRCLE, wide("current")).unwrap();
    assert_eq!(s.revision(), revision, "nothing moves");
}

/// The published schema takes 2 to 512 footprints, as the command does.
#[test]
fn the_schema_states_the_footprint_limits() {
    let schema = crate::ParamKind::CircleFootprintIds.schema();
    assert_eq!((&schema["minItems"], &schema["maxItems"]), (&json!(2), &json!(MAX_FOOTPRINTS)));
    let ids = |count: usize| json!((1..=count).map(|id| format!("footprint-{id}")).collect::<Vec<_>>());
    for (count, accepted) in [(1, false), (2, true), (MAX_FOOTPRINTS, true), (MAX_FOOTPRINTS + 1, false)] {
        assert_eq!(crate::ParamKind::CircleFootprintIds.validate(&ids(count)).is_ok(), accepted, "{count}");
    }
}

/// Refused requests leave the board as it was: too few parts, an unknown or locked one, a step
/// past a full turn, a place off the range and an extra turn that would be ignored.
#[test]
fn bad_requests_change_nothing() {
    let (mut s, ids) = board(4);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let base = request(&ids);
    for extra in [
        json!({"footprints":[ids[0]]}),
        json!({"footprints":[ids[0], "footprint-9999"]}),
        json!({"step_mdeg":120_000}),
        json!({"step_mdeg":0}),
        json!({"start_mdeg":360_000}),
        json!({"radius_nm":0}),
        json!({"radius_nm":MAX_RADIUS_NM}),
        json!({"rotation":90}),
        json!({"facing":"left"}),
    ] {
        let error = run(&mut s, ARRANGE_ON_CIRCLE, with(base.clone(), extra.clone())).unwrap_err();
        assert!(matches!(error.code(), ErrorCode::InvalidParams | ErrorCode::NotFound), "{extra}: {error}");
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "{extra}");
    }
    let mut project = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut project.board).footprints[1].locked = true;
    s.open_snapshot(Arc::new(project));
    let locked = s.revision();
    let error = run(&mut s, ARRANGE_ON_CIRCLE, base).unwrap_err();
    assert!(error.to_string().contains("Locked footprints"), "{error}");
    assert_eq!(s.revision(), locked);
}

/// Tracks on a moved pad follow it and are named in the reply.
#[test]
fn track_ends_follow_the_arranged_pads() {
    let (mut s, ids) = board(2);
    let target = s.project().unwrap().board_target().unwrap();
    let pad = |s: &Session| {
        let view = s.project().unwrap().board_view(target).unwrap();
        view.footprint(&ids[0]).unwrap().pads[0].center
    };
    let layer = s.project().unwrap().board.setup.as_ref().unwrap().copper_stack().next().unwrap().layer;
    let from = pad(&s);
    let params = json!({"board":target.board,"layer":layer,"width_nm":200_000,"points":[from, {"x_nm":from.x_nm,"y_nm":from.y_nm - 10 * MM}]});
    run(&mut s, crate::ADD_TRACKS, params).unwrap();
    let reply = run(&mut s, ARRANGE_ON_CIRCLE, with(request(&ids), json!({"facing":"center"}))).unwrap();
    assert_eq!(reply["dragged_tracks"]["count"], 1);
    let end = pad(&s);
    let view = s.project().unwrap().board_view(target).unwrap();
    let track = &view.tracks()[0];
    assert!(track.start == end || track.end == end);
}

/// An arrangement that turns a part out of a gap dimension is refused, and can be reviewed and
/// accepted.
#[test]
fn an_arrangement_that_loses_a_gap_can_be_previewed() {
    use crate::board::relations::{commands, tests as relations};
    let mut s = relations::fixture(false);
    let (a, b) = (relations::pick(&mut s, 0, "pad.edge", Some("1")), relations::pick(&mut s, 1, "pad.edge", Some("1")));
    let gap = relations::add(&mut s, "gap", a, b);
    let parts: Vec<_> = s.project().unwrap().board.footprints()[..2].iter().map(|f| format!("footprint-{}", f.id)).collect();
    let params =
        json!({"footprints":parts,"center":{"x_nm":30_000_000,"y_nm":30_000_000},"radius_nm":8_000_000,"step_mdeg":90_000,"facing":"center"});
    let refused = relations::unchanged(&mut s, |s| relations::run(s, ARRANGE_ON_CIRCLE, params.clone()));
    assert_eq!(refused.details()["reason"], "would_lose", "{refused}");
    let intent = json!({"intent":{"command":ARRANGE_ON_CIRCLE,"params":params}});
    let preview = relations::run(&mut s, commands::PREVIEW, intent).unwrap()["relation_preview"].clone();
    let losses: Vec<_> = preview["disclosure"]["losses"].as_array().unwrap().iter().map(|row| row["id"].clone()).collect();
    assert_eq!(losses, [gap]);
    relations::run(&mut s, commands::APPLY, json!({"token":preview["token"],"accept_loss":losses,"confirm_remaps":[]})).unwrap();
    let placed = s.project().unwrap().board.footprints();
    assert_eq!(placed[0].rotation.abs_diff(placed[1].rotation) % 180, 90);
}
