//! A reached shove plan must place as returned. With same-net merging off, placement lets a
//! displaced track come within clearance of other copper of its net only near a contact the
//! two already had; the planner holds its displacements to that same rule. Every case here
//! plans on the bundled dual-led example and submits the plan unchanged to `pcb.add_tracks`.
use super::*;
use crate::board::{clearance::ObjectKind, route::PLAN_ROUTE};

/// The bundled two-layer example board.
fn dual_led() -> Session {
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../../../../../examples/dual-led.pc")).unwrap().project);
    s
}

fn nm(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Plan through the shared command, as a GUI or MCP client does.
fn plan(s: &mut Session, layer: Uuid, from: Point, to: Point, mode: &str, posture: &str, merge: bool) -> Value {
    let params = json!({"layer":layer,"from":from,"to":to,"mode":mode,"posture":posture,"merge_same_net":merge});
    s.execute(PLAN_ROUTE, &params).unwrap()["route_plan"].take()
}

/// Dry-run the plan exactly as returned: same points, width, replacements, via moves, merge
/// choice and revision.
fn place(s: &mut Session, plan: &Value) -> Result<Value, CommandError> {
    s.execute(
        ADD_TRACKS,
        &json!({"board":plan["board"],"layer":plan["layer"],"width_nm":plan["width_nm"],"points":plan["points"],
            "replacements":plan["replacements"],"via_moves":plan["via_moves"],"merge_same_net":plan["merge_same_net"],
            "expected_revision":s.revision(),"dry_run":true}),
    )
}

fn reached(plan: &Value) -> bool {
    plan["outcome"]["kind"] == "reached"
}

fn displaced(plan: &Value) -> usize {
    plan["replacements"].as_array().map_or(0, Vec::len)
}

/// The reported case: the direct elbow pushed a track across other copper of its own net, so
/// the preview reached and the unchanged submission was refused. The plan now reaches by a
/// push that placement accepts.
#[test]
fn the_reported_shove_reaches_with_a_plan_that_places() {
    let mut s = dual_led();
    let top = copper_layers(&s)[0];
    let plan = plan(&mut s, top, nm(-16_972_655, -1_802_344), nm(-12_075_080, 1_281_050), "shove", "orthogonal", false);
    assert!(reached(&plan), "{plan}");
    assert!(displaced(&plan) > 0, "{plan}");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    place(&mut s, &plan).unwrap_or_else(|error| panic!("{error:?}: {plan}"));
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap(), "a dry run edits nothing");
}

/// Merging same-net copper is the explicit way to allow the new contact: the same request
/// keeps its direct elbow and its two pushed tracks, and places.
#[test]
fn merging_keeps_the_direct_shove_and_places_it() {
    let mut s = dual_led();
    let top = copper_layers(&s)[0];
    let (from, to) = (nm(-16_972_655, -1_802_344), nm(-12_075_080, 1_281_050));
    let plan = plan(&mut s, top, from, to, "shove", "orthogonal", true);
    assert!(reached(&plan), "{plan}");
    assert_eq!(plan["points"], json!([from, nm(to.x_nm, from.y_nm), to]));
    assert_eq!(displaced(&plan), 2, "{plan}");
    place(&mut s, &plan).unwrap_or_else(|error| panic!("{error:?}: {plan}"));
}

/// A push whose only way through brings the displaced track onto a pad of its own net that
/// it did not touch is blocked, moves nothing and names that pad. With merging on the same
/// push reaches and places.
#[test]
fn a_push_into_new_contact_with_its_own_net_is_blocked_and_names_the_copper() {
    let mut s = dual_led();
    let top = copper_layers(&s)[0];
    let (from, to) = (nm(-13_889_730, -5_221_634), nm(-6_030_551, -7_668_183));
    let blocked = plan(&mut s, top, from, to, "shove", "orthogonal", false);
    assert_eq!(blocked["outcome"]["kind"], "blocked", "{blocked}");
    assert_eq!(displaced(&blocked), 0, "{blocked}");
    let name = blocked["blocker"].as_str().unwrap_or_else(|| panic!("no blocker: {blocked}"));

    let merged = plan(&mut s, top, from, to, "shove", "orthogonal", true);
    assert!(reached(&merged), "{merged}");
    assert_eq!(displaced(&merged), 1, "{merged}");
    // The blocker is the pad in the way, on the one net of the track the push moves: not the
    // pushed track itself and not copper of another net.
    let pushed = merged["replacements"][0]["track"].as_str().unwrap_or_else(|| panic!("no pushed track: {merged}"));
    let query = query(&s);
    let copper = |name: &str| query.objects().iter().find(|object| object.name == name).unwrap_or_else(|| panic!("unknown copper {name}"));
    let (blocker, pushed) = (copper(name), copper(pushed));
    assert_eq!(blocker.kind, ObjectKind::Pad, "{name} is a pad");
    assert_eq!(pushed.kind, ObjectKind::Track);
    assert_eq!(pushed.intended_nets.len(), 1, "the pushed track has one net");
    assert_eq!(blocker.intended_nets, pushed.intended_nets, "{name} is on the pushed track's net");
    place(&mut s, &merged).unwrap_or_else(|error| panic!("{error:?}: {merged}"));
}

/// Two runs of one net displaced by the same route must not end up crossing each other or
/// lying on the same segment. Either the plan avoids it or the route is refused; a reached
/// plan places.
#[test]
fn displaced_runs_of_one_net_stay_apart() {
    let mut s = dual_led();
    let layers = copper_layers(&s);
    let cases = [(layers[1], nm(-3_775_036, -594_331), nm(5_498_139, 7_473_323)), (layers[0], nm(-8_694_445, 12_955_136), nm(-4_538_535, -274_191))];
    for (layer, from, to) in cases {
        let plan = plan(&mut s, layer, from, to, "shove_vias", "diagonal", false);
        if reached(&plan) {
            place(&mut s, &plan).unwrap_or_else(|error| panic!("{error:?}: {plan}"));
        } else {
            assert_eq!(displaced(&plan), 0, "{plan}");
        }
    }
}

/// The cheap test that skips an earlier displaced leg never skips one inside the clearance:
/// boxes count as apart only when one axis alone already separates them by that much.
#[test]
fn only_boxes_a_full_clearance_apart_skip_the_exact_gap() {
    let leg = |from: Point, to: Point| Contour::capsule(from, to, 100_000.).bounds();
    let (a, right, above) = (leg(nm(0, 0), nm(1_000_000, 0)), leg(nm(1_400_000, 0), nm(2_000_000, 0)), leg(nm(0, 500_000), nm(1_000_000, 500_000)));
    // 200 um between the boxes along x, 300 um along y.
    assert!(apart(&a, &right, 200_000.) && apart(&right, &a, 200_000.));
    assert!(!apart(&a, &right, 200_001.) && !apart(&right, &a, 200_001.));
    assert!(apart(&a, &above, 300_000.) && apart(&above, &a, 300_000.));
    assert!(!apart(&a, &above, 300_001.) && !apart(&above, &a, 300_001.));
    assert!(!apart(&a, &a, 0.));
}

/// Reached plans from fixed pseudo-random starts and ends, on both layers and in both shove
/// modes, all place unchanged. Enough of them displace copper for the check to mean something.
#[test]
fn reached_shove_plans_place_unchanged() {
    let mut s = dual_led();
    let layers = copper_layers(&s);
    let (mut low, mut high) = (nm(i64::MAX, i64::MAX), nm(i64::MIN, i64::MIN));
    for track in view(&s).tracks() {
        for point in [track.start, track.end] {
            low = nm(low.x_nm.min(point.x_nm), low.y_nm.min(point.y_nm));
            high = nm(high.x_nm.max(point.x_nm), high.y_nm.max(point.y_nm));
        }
    }
    let mut seed = 0x1926_u64;
    let mut next = |low: i64, high: i64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        low + ((seed >> 33) as i64).rem_euclid(high - low + 1)
    };
    let (mut plans, mut pushing, mut refused) = (0, 0, Vec::new());
    for _ in 0..200 {
        let from = nm(next(low.x_nm, high.x_nm), next(low.y_nm, high.y_nm));
        let to = nm(next(low.x_nm, high.x_nm), next(low.y_nm, high.y_nm));
        let layer = layers[next(0, 1) as usize];
        let mode = if next(0, 1) == 0 { "shove" } else { "shove_vias" };
        let params = json!({"layer":layer,"from":from,"to":to,"mode":mode,"posture":"orthogonal"});
        // A start inside copper clearance or a zero-length request is not a plan.
        let Ok(mut reply) = s.execute(PLAN_ROUTE, &params) else { continue };
        let plan = reply["route_plan"].take();
        if !reached(&plan) {
            continue;
        }
        plans += 1;
        pushing += usize::from(displaced(&plan) > 0);
        if let Err(error) = place(&mut s, &plan) {
            refused.push(format!("{params}: {error:?}"));
        }
    }
    assert!(refused.is_empty(), "{} of {plans} reached plans were refused:\n{}", refused.len(), refused.join("\n"));
    assert!(pushing >= 20, "only {pushing} of {plans} reached plans displaced copper");
}
