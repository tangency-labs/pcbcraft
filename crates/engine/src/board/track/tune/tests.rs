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
    assert!(error.contains("clearance") && error.contains(&obstacle.to_string()), "{error}");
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
