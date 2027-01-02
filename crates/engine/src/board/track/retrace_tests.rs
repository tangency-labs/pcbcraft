//! Rule retrace and widening on authored geometry through the production command.
use super::{Track, retrace::MAX_SELECTION, tests::view};
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CHECK_DESIGN, CommandError, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, RETRACE_TRACKS,
    SET_COPPER_LOCKED, SET_RULES, Session,
    board::{
        compound_pad::{Anchor, CompoundPad, Primitive},
        definition::{CURRENT_FORMAT, PadShape},
        pad_process::Process,
        rules::Values as RuleValues,
        setup::LayerPurpose,
        zones::{ADD_ZONE, Connection, Options},
    },
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// A two-layer board with 0.2 mm minimum width, `preferred` width and 0.13 mm clearance;
/// returns the session, board and front copper layer.
fn fixture(preferred: i64) -> (Session, Uuid, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let board = view(&s).target.board;
    let layer = super::tests::copper_layers(&s)[0];
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: preferred, clearance_nm: 130_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":rules})).unwrap();
    (s, board, layer)
}

/// Add one polyline through `ADD_TRACKS` and return the new track UUIDs.
fn add(s: &mut Session, board: Uuid, layer: Uuid, width: i64, coords: &[(i64, i64)]) -> Vec<Uuid> {
    let before: Vec<_> = view(s).tracks().iter().map(|t| t.id).collect();
    let points: Vec<_> = coords.iter().map(|&(x, y)| json!({"x_nm": x, "y_nm": y})).collect();
    s.apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().filter_map(|t| (!before.contains(&t.id)).then_some(t.id)).collect()
}

/// The stored track with `id`.
fn track(s: &Session, id: Uuid) -> Track {
    view(s).tracks().iter().find(|t| t.id == id).unwrap().clone()
}

/// Original rule-retrace scenarios explicitly opt in to both shrinking and partial fits.
fn basic(s: &Session, board: Uuid, ids: &[Uuid]) -> Value {
    json!({"board":board,"tracks":ids,"expected_revision":s.revision(),"match_preferred":true,"largest_fit":true})
}

/// Execute `pcb.retrace_tracks` and return its report.
fn run(s: &mut Session, p: &Value) -> Value {
    let mut params = p.clone();
    if params["dry_run"] != true {
        params["dry_run"] = json!(true);
        let preview = s.execute(RETRACE_TRACKS, &params).unwrap();
        params["dry_run"] = json!(false);
        params["reviewed"] = preview["retrace_tracks"]["changes"].clone();
    }
    s.execute(RETRACE_TRACKS, &params).unwrap()["retrace_tracks"].clone()
}

/// Exact and fallback widening never take width away. Only Match preferred may shrink.
#[test]
fn retrace_width_policies_and_no_fit() {
    let (mut s, b, l) = fixture(300_000);
    let ids = add(&mut s, b, l, 400_000, &[(0, 0), (5_000_000, 0)]);
    let mut p = json!({"board":b,"tracks":ids,"expected_revision":s.revision()});
    assert_eq!(run(&mut s, &p)["segments"][0]["stop"]["reason"], "widen_only");
    p["largest_fit"] = json!(true);
    assert_eq!(run(&mut s, &p)["changed"], false);
    p["match_preferred"] = json!(true);
    p["largest_fit"] = json!(false);
    assert_eq!(run(&mut s, &p)["segments"][0]["narrowed"], true);
    assert_eq!(track(&s, ids[0]).width_nm, 300_000);
    for (pitch, width) in [(330_000, 200_000), (350_000, 240_000)] {
        let (mut s, b, _, ids) = pair(300_000, [200_000, 200_000], pitch, true);
        let mut p = json!({"board":b,"tracks":[ids[0]],"expected_revision":s.revision()});
        let exact = run(&mut s, &p);
        assert_eq!(exact["changed"], false);
        assert_eq!(exact["segments"][0]["stop"]["blocker"], json!(ids[1]));
        p["largest_fit"] = json!(true);
        assert_eq!(run(&mut s, &p)["segments"][0]["new_width_nm"], width);
    }
}

/// A preserved width is not a blocker for an explicit step, including on a mixed-width run.
#[test]
fn retrace_keeps_explicit_steps_independent_of_widen_only() {
    for scope in ["segment", "whole_track"] {
        let (mut s, b, l) = fixture(250_000);
        let mut ids = add(&mut s, b, l, 300_000, &[(0, 0), (3_000_000, 0)]);
        ids.extend(add(&mut s, b, l, 200_000, &[(3_000_000, 0), (6_000_000, 0)]));
        let params = json!({"board":b,"tracks":ids,"expected_revision":s.revision(),"widen_scope":scope,
            "widen":{"steps_nm":{(l.to_string()):[400_000]}}});
        let report = run(&mut s, &params);
        for row in report["segments"].as_array().unwrap() {
            assert_eq!(row["steps_taken_nm"], json!([400_000]));
            assert_eq!(row["stop"]["reason"], "last_step");
        }
        for id in ids {
            assert_eq!(track(&s, id).width_nm, 400_000);
        }
    }
}

/// Neither matching the rule nor explicit steps may override protected routing.
fn assert_reserved(s: &mut Session, reason: &str) {
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    let layer = super::tests::copper_layers(s)[0];
    let params = json!({"board":view(s).target.board,"all_routes":true,"match_preferred":true,"expected_revision":s.revision(),
        "widen":{"steps_nm":{(layer.to_string()):[400_000]}}});
    let report = run(s, &params);
    let rows = report["segments"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert_eq!(rows.len(), view(s).tracks().len());
    for row in rows {
        assert_eq!(row["stop"]["reason"], reason, "{row}");
        assert_eq!(row["new_width_nm"], row["old_width_nm"]);
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
}

/// Both sides of the differential pair retain their original geometry.
#[test]
fn retrace_protects_differential_pair() {
    use super::pair_route::tests::{MM, fixture, p, request, route};
    let mut f = fixture();
    let params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(14 * MM, 8 * MM), p(20 * MM, 8 * MM)]);
    route(&mut f.s, params).unwrap();
    assert_reserved(&mut f.s, "differential_pair");
}

/// Matched paths stay untouched; losing an endpoint refuses even a board-wide preview.
#[test]
fn retrace_protects_matched_paths_and_refuses_missing_endpoint() {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, resistor, route_u};
    let (mut s, parts) = chain_fixture(&vec![resistor(); 4], &[((0, "2"), (1, "1")), ((2, "2"), (3, "1"))]);
    let members = [0, 2].map(|i| {
        let (from, _, a) = netted_pad(&s, &parts[i]);
        let (to, _, b) = netted_pad(&s, &parts[i + 1]);
        route_u(&mut s, a, b, 3_000_000);
        json!({"kind":"path","from":from,"to":to})
    });
    let group = json!({"expected_revision":s.revision(),"name":"TX","members":members,"reference":null,
        "tolerance":{"kind":"absolute","length_nm":1_000_000},"max_pair_skew_nm":150_000});
    s.execute(crate::board::matching_groups::CREATE, &group).unwrap();
    assert_reserved(&mut s, "length_matched");
    let delete = json!({"items":{"footprints":[parts[0]]},"expected_revision":s.revision()});
    s.execute(crate::board::clipboard::DELETE, &delete).unwrap();
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    let params = json!({"board":view(&s).target.board,"all_routes":true,"dry_run":true,"expected_revision":s.revision()});
    assert!(matches!(s.execute(RETRACE_TRACKS, &params), Err(CommandError::Unavailable(message)) if message.contains("Matching group TX")));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
}

/// Reviewed subsets keep the original shared fit; forged and stale changes leave history alone.
#[test]
fn retrace_reviewed_routes() {
    let (mut s, b, _, ids) = pair(300_000, [200_000, 200_000], 370_000, true);
    let before = s.snapshot().unwrap();
    let mut p = json!({"board":b,"all_routes":true,"largest_fit":true,"expected_revision":s.revision(),"dry_run":true});
    let mut changes = run(&mut s, &p)["changes"].clone();
    assert_eq!(changes.as_object().unwrap().len(), 2);
    changes.as_object_mut().unwrap().remove(&ids[1].to_string());
    p["dry_run"] = json!(false);
    assert!(s.execute(RETRACE_TRACKS, &p).is_err());
    for key in ["revision", "old_width_nm", "requested_width_nm", "new_width_nm"] {
        p["reviewed"] = changes.clone();
        p["reviewed"][ids[0].to_string()][key] = json!(999_999);
        assert!(s.execute(RETRACE_TRACKS, &p).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    p["reviewed"] = changes;
    s.execute(RETRACE_TRACKS, &p).unwrap();
    assert_eq!(ids.map(|id| track(&s, id).width_nm), [240_000, 200_000]);
    assert!(s.execute(RETRACE_TRACKS, &p).is_err());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(ids.map(|id| track(&s, id).width_nm), [200_000, 200_000]);
}

/// A rejected exact growth must not disqualify its safe shrinking neighbour.
#[test]
fn retrace_exact_keeps_safe_shrink_beside_blocked_growth() {
    for first_lower in [true, false] {
        let (mut s, b, _, ids) = pair(300_000, [350_000, 200_000], 410_000, first_lower);
        let mut p = basic(&s, b, &ids);
        p["largest_fit"] = json!(false);
        p["dry_run"] = json!(true);
        let preview = run(&mut s, &p);
        assert_eq!(preview["changes"].as_object().unwrap().len(), 1);
        assert_eq!(preview["changes"][ids[0].to_string()]["new_width_nm"], 300_000);
        let growth = &preview["segments"][usize::from(first_lower)];
        assert_eq!(growth["track"], json!(ids[1]));
        assert_eq!(growth["stop"]["reason"], "clearance");
        assert_eq!(growth["stop"]["blocker"], json!(ids[0]));
        p["dry_run"] = json!(false);
        assert_eq!(run(&mut s, &p), preview);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [300_000, 200_000]);
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// Excluding a shrink cannot silently change or invalidate the reviewed growth beside it.
#[test]
fn retrace_rechecks_joint_clearance() {
    let (mut s, b, _, ids) = pair(300_000, [200_000, 400_000], 440_000, true);
    let before = s.snapshot().unwrap();
    let mut p = json!({"board":b,"all_routes":true,"match_preferred":true,"expected_revision":s.revision(),"dry_run":true});
    let mut changes = run(&mut s, &p)["changes"].clone();
    assert_eq!(changes.as_object().unwrap().len(), 2);
    changes.as_object_mut().unwrap().remove(&ids[1].to_string());
    p["reviewed"] = changes;
    p["dry_run"] = json!(false);
    assert!(matches!(s.execute(RETRACE_TRACKS,&p),Err(CommandError::InvalidParams(msg)) if msg.contains("unsafe")));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Retrace a named net to its class width, leaving free copper alone. A placed pad relation
/// requires a budgeted post-edit contact walk before the prepared edit can be committed.
#[test]
fn retrace_net_class_steps_through_relation_contacts() {
    use crate::board::{
        power::tests::command::drop_command::net_pads,
        relations::tests::{add as relate, origin, pick},
    };
    let mut s = super::tests::routed_fixture();
    let b = view(&s).target.board;
    let l = super::tests::copper_layers(&s)[0];
    let (_, pads, target) = net_pads(&s);
    let a = pads[0].2;
    let chosen = add(&mut s, b, l, 200_000, &[(a.x_nm, a.y_nm), (a.x_nm, a.y_nm + 4_000_000)]);
    let free = add(&mut s, b, l, 200_000, &[(0, 60_000_000), (4_000_000, 60_000_000)]);
    s.apply(crate::net_classes::CREATE, &json!({"name":"Wide","rules":{"preferred_track_width_nm":300_000},"expected_revision":s.revision()}))
        .unwrap();
    let class = s.project().unwrap().net_classes().definitions[0].id;
    s.apply(crate::nets::SET_CLASSES, &json!({"target":target,"classes":[class],"expected_revision":s.revision()})).unwrap();
    let pad = pick(&mut s, 0, "pad.center", Some("1"));
    relate(&mut s, "horizontal", origin(), pad);
    let before = track(&s, chosen[0]);
    let counts = |s: &mut Session| s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap()["design_check"]["counts"].clone();
    let baseline = counts(&mut s);
    let mut p = json!({"board":b,"target":target,"expected_revision":s.revision()});
    p["dry_run"] = json!(true);
    let preview = run(&mut s, &p);
    let nets = json!({"board":b,"targets":[target],"expected_revision":s.revision(),"dry_run":true});
    assert_eq!(run(&mut s, &nets), preview);
    p["dry_run"] = json!(false);
    p["reviewed"] = preview["changes"].clone();
    let mut job = s.prepare_copper_edit_owned(RETRACE_TRACKS, p.clone()).unwrap();
    let mut saw_contacts = false;
    while !job.step(1) {
        saw_contacts |= job.progress().stage == "Preparing pad contacts";
    }
    let prepared = job.take_result().unwrap().unwrap();
    assert!(saw_contacts);
    s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(track(&s, chosen[0]), Track { width_nm: 300_000, ..before });
    assert_eq!(track(&s, free[0]).width_nm, 200_000);
    assert_eq!(counts(&mut s), baseline);
    p.as_object_mut().unwrap().remove("reviewed");
    p["expected_revision"] = json!(s.revision());
    assert_eq!(run(&mut s, &p)["changed"], false);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(track(&s, chosen[0]).width_nm, 200_000);
}

/// Add a track keepout beyond `edge` in board coordinates.
fn restrict_tracks(s: &mut Session, edge: i64) {
    use crate::board::{
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let fp = board.footprints()[0].clone();
    let local = |x, y| Point { x_nm: x - fp.x_nm, y_nm: y - fp.y_nm };
    let def = board.definitions.values_mut().find(|d| d.id == fp.definition && d.revision == fp.definition_revision).unwrap();
    Arc::make_mut(def).rule_areas.push(RuleArea {
        id: "retrace-limit".into(),
        name: Some("Width Limit".into()),
        boundary: vec![local(2_000_000, edge), local(4_000_000, edge), local(4_000_000, 12_000_000), local(2_000_000, 12_000_000)],
        holes: vec![],
        layers: vec![CopperSelector::Mounting],
        disallow: vec![Restriction::Tracks],
        allow_pad_nets: vec![],
    });
    s.open_snapshot(Arc::new(project));
}

/// A keepout 0.175 mm from the centerline caps a continuous retrace just below 0.35 mm;
/// stepped widening reaches 0.30 mm but cannot take the 0.40 mm step.
#[test]
fn retrace_and_widen_stop_at_footprint_rule_area() {
    for stepped in [false, true] {
        let mut s = super::tests::routed_fixture();
        let b = view(&s).target.board;
        let l = super::tests::copper_layers(&s)[0];
        let rules = RuleValues { preferred_track_width_nm: if stepped { 250_000 } else { 400_000 }, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":rules})).unwrap();
        let ids = add(&mut s, b, l, 200_000, &[(0, 10_000_000), (6_000_000, 10_000_000)]);
        restrict_tracks(&mut s, 10_175_000);
        let mut p = basic(&s, b, &ids);
        if stepped {
            p["widen"] = json!({"steps_nm":{(l.to_string()):[300_000,400_000]}});
        }
        let report = run(&mut s, &p);
        let stop = &report["segments"][0]["stop"];
        assert_eq!(stop["reason"], "rule_area", "{report}");
        assert!(stop["blocker"].as_str().unwrap().contains("Width Limit"));
        let width = track(&s, ids[0]).width_nm;
        if stepped {
            assert_eq!(width, 300_000);
        } else {
            assert!((349_990..=350_000).contains(&width), "{report}");
        }
        let drc = s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap();
        let counts = drc["design_check"]["counts"].as_object().unwrap();
        for kind in ["rule_area", "clearance", "short"] {
            assert_eq!(counts.get(kind).and_then(Value::as_u64).unwrap_or(0), 0, "{drc}");
        }
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// 0.13 mm spacing derives from the fixture rule (IPC-2221A §6.3 Table 6-1 B4, 31–50 V).
#[test]
fn retrace_to_rule_width_unchanged_without_widen() {
    let (mut s, b, l) = fixture(500_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    let blocker = add(&mut s, b, l, 200_000, &[(0, 430_000), (5_000_000, 430_000)]);
    let t = track(&s, chosen[0]);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"][0]["preferred_nm"], 500_000);
    assert_eq!(r["narrowed"][0]["retrace_width_nm"], 400_000);
    assert_eq!(r["narrowed"][0]["stop"]["blocker"], json!(blocker[0]));
    // A narrowing is also the segment's stop, never a default `last_step`.
    assert_eq!(r["segments"][0]["stop"], r["narrowed"][0]["stop"]);
    let u = track(&s, chosen[0]);
    assert_eq!((u.id, u.start, u.end, u.width_nm), (t.id, t.start, t.end, 400_000));
}

/// Widening steps in sorted order and stops at the first clearance blocker.
#[test]
fn widen_steps_until_clearance() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    let blocker = add(&mut s, b, l, 200_000, &[(0, 430_000), (5_000_000, 430_000)]);
    add(&mut s, b, l, 200_000, &[(0, -430_000), (5_000_000, -430_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[500_000,300_000,400_000]}});
    let r = run(&mut s, &p);
    assert_eq!(r["steps_sorted"], true);
    assert_eq!(r["segments"][0]["steps_taken_nm"], json!([300_000, 400_000]));
    assert_eq!(r["segments"][0]["stop"]["reason"], "clearance");
    assert!(r["segments"][0]["stop"]["blocker"].is_string());
    assert_eq!(track(&s, chosen[0]).width_nm, 400_000);
    assert_eq!(track(&s, blocker[0]).width_nm, 200_000);
    let check = s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap();
    assert_eq!(check["design_check"]["counts"]["clearance"].as_u64().unwrap_or(0), 0);
    assert_eq!(check["design_check"]["counts"]["short"].as_u64().unwrap_or(0), 0);
}

/// Widening never exceeds the narrowest joined via land.
#[test]
fn widen_never_exceeds_pad() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    s.apply(ADD_VIA, &json!({"board":b,"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000,600_000,800_000]}});
    let r = run(&mut s, &p);
    assert_eq!(track(&s, chosen[0]).width_nm, 600_000);
    assert_eq!(r["segments"][0]["stop"]["reason"], "pad_limit");
}

/// Lock `ids` through `SET_COPPER_LOCKED`.
fn lock(s: &mut Session, b: Uuid, ids: &[Uuid]) {
    s.apply(SET_COPPER_LOCKED, &json!({"board":b,"tracks":ids,"locked":true,"expected_revision":s.revision()})).unwrap();
}

/// Explicit locks protect copper independently of routing constraints.
#[test]
fn widen_skips_locked_and_exempt() {
    // This base has only fixed copper, not a separate cleanup exemption flag.
    widen_never_touches_locked_track();
}

/// A locked track is reported and left untouched, with no edit published.
#[test]
fn widen_never_touches_locked_track() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    lock(&mut s, b, &chosen);
    let t = track(&s, chosen[0]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000,600_000]}});
    let rev = s.revision();
    let r = run(&mut s, &p);
    assert_eq!(r["locked_count"], 1);
    assert_eq!(r["locked"], json!(chosen));
    assert_eq!(r["segments"][0]["stop"]["reason"], "locked");
    assert_eq!(track(&s, t.id), t);
    assert_eq!(s.revision(), rev);
}

/// Segment scope keeps partial gains; whole-track scope rolls a failed step back for the run.
#[test]
fn segment_vs_whole_track_scope() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    assert_eq!(chosen.len(), 3);
    add(&mut s, b, l, 200_000, &[(4_000_000, 430_000), (5_000_000, 430_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000,500_000]}});
    p["dry_run"] = json!(true);
    let segment = run(&mut s, &p);
    let count = |r: &Value, w: i64| r["segments"].as_array().unwrap().iter().filter(|v| v["new_width_nm"] == w).count();
    assert_eq!(count(&segment, 500_000), 2);
    p["widen_scope"] = json!("whole_track");
    let whole = run(&mut s, &p);
    assert_eq!(count(&whole, 400_000), 3);
}

/// Dry run reports exactly what apply then publishes as one undo step.
#[test]
fn widen_dry_run_equals_apply_report() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 300_000, &[(0, 0), (5_000_000, 0)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    p["dry_run"] = json!(true);
    let preview = run(&mut s, &p);
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    p["dry_run"] = json!(false);
    assert_eq!(run(&mut s, &p), preview);
    assert_eq!(s.revision(), rev + 1);
    let reopened = crate::persistence::decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(reopened.board.tracks[0].width_nm, 400_000);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Refused `widen` value: the command fails as invalid params and changes nothing.
fn assert_widen_refused(s: &mut Session, p: &Value, widen: Value) {
    let mut p = p.clone();
    p["widen"] = widen;
    let revision = s.revision();
    let result = s.execute(RETRACE_TRACKS, &p);
    assert!(matches!(result, Err(CommandError::InvalidParams(_))), "{result:?}");
    assert_eq!(s.revision(), revision);
}

/// `widen` must use the object form with one entry per layer and valid step lists.
/// Execution also rejects unknown layers, existing non-copper layers, and case-variant
/// duplicate track UUIDs.
#[test]
fn widen_refuses_positional_array_and_case_variant_duplicate_layers() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    let p = basic(&s, b, &chosen);
    let lower = l.to_string();
    let upper = lower.to_uppercase();
    let positional = json!([{(lower.clone()): [300_000]}]);
    assert!(!super::retrace::valid_widen(&positional));
    assert_widen_refused(&mut s, &p, positional);
    let mut steps = serde_json::Map::new();
    steps.insert(lower.clone(), json!([300_000]));
    steps.insert(upper.clone(), json!([400_000]));
    let duplicate = json!({ "steps_nm": steps });
    assert!(!super::retrace::valid_widen(&duplicate));
    assert_widen_refused(&mut s, &p, duplicate);
    assert!(super::retrace::valid_widen(&json!({"steps_nm":{(upper): [300_000]}})), "one spelling of a layer is still valid");
    let silk = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let silk_steps = json!({"steps_nm":{(silk.to_string()): [300_000]}});
    assert!(super::retrace::valid_widen(&silk_steps), "the shape is valid without board context");
    assert_widen_refused(&mut s, &p, silk_steps);
    assert_widen_refused(&mut s, &p, json!({"steps_nm":{(Uuid::from_u128(7).to_string()): [300_000]}}));
    assert_widen_refused(&mut s, &p, json!({"steps_nm":{(lower.clone()): []}}));
    assert_widen_refused(&mut s, &p, json!({"steps_nm":{(lower): [300_000, 300_000]}}));
    let id_lower = chosen[0].to_string();
    let id_upper = id_lower.to_uppercase();
    let dup_tracks = json!([id_lower, id_upper]);
    assert!(!super::retrace::valid_track_ids(&dup_tracks));
    let mut bad_tracks = p.clone();
    bad_tracks["tracks"] = dup_tracks;
    assert!(matches!(s.execute(RETRACE_TRACKS, &bad_tracks), Err(CommandError::InvalidParams(_))));
    assert_eq!(track(&s, chosen[0]).width_nm, 250_000);
}

/// Two parallel 5 mm tracks with fixed UUIDs at `widths` and centerline `pitch`; the first
/// track gets the lower UUID when `first_lower`, so each case runs in both UUID orders.
fn pair(preferred: i64, widths: [i64; 2], pitch: i64, first_lower: bool) -> (Session, Uuid, Uuid, [Uuid; 2]) {
    let (mut s, b, l) = fixture(preferred);
    let raw: [u128; 2] = if first_lower { [0x7100_0001, 0x7100_0002] } else { [0x7100_0002, 0x7100_0001] };
    let ids = raw.map(Uuid::from_u128);
    let mut project = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    for (n, (id, width)) in ids.iter().zip(widths).enumerate() {
        let y_nm = n as i64 * pitch;
        board.tracks.push(Track {
            id: *id,
            layer: l,
            width_nm: width,
            start: Point { x_nm: 0, y_nm },
            end: Point { x_nm: 5_000_000, y_nm },
            locked: false,
        });
    }
    board.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));
    (s, b, l, ids)
}

/// Plain retrace and widening do not depend on UUID order: shrinking neighbours narrow before
/// planning, and two tracks competing for one gap share continuous growth symmetrically.
#[test]
fn retrace_and_widen_are_independent_of_uuid_order() {
    for first_lower in [true, false] {
        // 0.25 mm next to 0.5 mm at 0.47 mm pitch: both fit at 0.25 mm once the wide one shrinks.
        let (mut s, b, _, ids) = pair(250_000, [250_000, 500_000], 470_000, first_lower);
        let p = basic(&s, b, &ids);
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [250_000, 250_000], "order {first_lower}: {r}");
        assert_eq!(r["narrowed"], json!([]));

        // Same, then one 0.3 mm step: both widen together (0.17 mm gap remains).
        let (mut s, b, l, ids) = pair(250_000, [250_000, 500_000], 470_000, first_lower);
        let mut p = basic(&s, b, &ids);
        p["widen"] = json!({"steps_nm":{(l.to_string()):[300_000]}});
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [300_000, 300_000], "order {first_lower}: {r}");
        assert_eq!(r["narrowed"], json!([]));

        // At 0.42 mm pitch each 0.3 mm step fits alone but not both: neither widens.
        let (mut s, b, l, ids) = pair(250_000, [250_000, 500_000], 420_000, first_lower);
        let mut p = basic(&s, b, &ids);
        p["widen"] = json!({"steps_nm":{(l.to_string()):[300_000]}});
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [250_000, 250_000], "order {first_lower}: {r}");
        for segment in r["segments"].as_array().unwrap() {
            assert_eq!(segment["stop"]["reason"], "clearance");
            assert_eq!(segment["steps_taken_nm"], json!([]));
        }

        // 0.37 mm pitch minus 0.13 mm clearance allows both to reach 0.24 mm.
        let (mut s, b, _, ids) = pair(250_000, [200_000, 200_000], 370_000, first_lower);
        let counts = |s: &mut Session| s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap()["design_check"]["counts"].clone();
        let baseline = counts(&mut s);
        let mut p = basic(&s, b, &ids);
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [240_000, 240_000], "order {first_lower}: {r}");
        assert_eq!(r["narrowed"].as_array().unwrap().len(), 2);
        assert!(r["narrowed"].as_array().unwrap().iter().all(|n| n["retrace_width_nm"] == 240_000 && n["stop"]["reason"] == "clearance"));
        assert_eq!(counts(&mut s), baseline);
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// A mandatory shrink on the far side of the second track frees room on the first run.
#[test]
fn retrace_uses_space_freed_by_rule_area_in_both_orders() {
    for first_lower in [true, false] {
        let mut s = super::tests::routed_fixture();
        let b = view(&s).target.board;
        let l = super::tests::copper_layers(&s)[0];
        let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":rules})).unwrap();
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let [a, b_id] = if first_lower { [1, 2] } else { [2, 1] }.map(Uuid::from_u128);
        for (id, width_nm, y_nm) in [(a, 200_000, 10_000_000), (b_id, 300_000, 10_420_000)] {
            board.tracks.push(Track { id, layer: l, width_nm, start: Point { x_nm: 0, y_nm }, end: Point { x_nm: 6_000_000, y_nm }, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));
        restrict_tracks(&mut s, 10_530_000);
        let mut p = basic(&s, b, &[a, b_id]);
        let r = run(&mut s, &p);
        assert_eq!(track(&s, a).width_nm, 300_000, "{r}");
        assert!((219_990..=220_000).contains(&track(&s, b_id).width_nm), "{r}");
        let limited = r["segments"].as_array().unwrap().iter().find(|v| v["track"] == json!(b_id)).unwrap();
        assert_eq!(limited["stop"]["reason"], "rule_area");
        assert!(limited["stop"]["blocker"].as_str().unwrap().contains("Width Limit"));
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// A locked middle segment splits a `whole_track` run so unlocked ends widen independently.
/// A narrowed member stops its whole run with its own reason.
#[test]
fn whole_track_run_with_locked_or_narrowed_member() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    let middle = chosen.iter().copied().find(|&id| track(&s, id).start.x_nm.min(track(&s, id).end.x_nm) == 3_000_000).unwrap();
    lock(&mut s, b, &[middle]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
    p["widen_scope"] = json!("whole_track");
    let r = run(&mut s, &p);
    for segment in r["segments"].as_array().unwrap() {
        if segment["track"] == json!(middle) {
            assert_eq!(segment["stop"]["reason"], "locked");
            assert_eq!(segment["new_width_nm"], 250_000);
        } else {
            assert_eq!(segment["new_width_nm"], 400_000, "{r}");
            assert_eq!(segment["steps_taken_nm"], json!([400_000]));
            assert_eq!(segment["stop"]["reason"], "last_step");
        }
    }
    assert_eq!(track(&s, middle).width_nm, 250_000);

    // Unlocked run whose middle is narrowed to 0.24 mm by a blocker 0.35 mm away.
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    let blocker = add(&mut s, b, l, 200_000, &[(4_000_000, 350_000), (5_000_000, 350_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
    p["widen_scope"] = json!("whole_track");
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"].as_array().unwrap().len(), 1);
    assert_eq!(r["narrowed"][0]["retrace_width_nm"], 240_000);
    for segment in r["segments"].as_array().unwrap() {
        assert_eq!(segment["stop"]["reason"], "clearance", "{r}");
        assert_eq!(segment["stop"]["blocker"], json!(blocker[0]));
        assert_eq!(segment["steps_taken_nm"], json!([]));
    }
}

/// Retracing runs on the resumable copper worker, yields across steps, honors cancellation
/// without mutating state, runs full candidate validation once on the worker, and rejects
/// stale prepared edits at commit.
#[test]
fn retrace_defers_work_to_resumable_worker_and_cancels_cleanly() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 200_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let mut params = basic(&s, b, &chosen);
    params["widen"] = json!({"steps_nm":{(l.to_string()):[350_000, 450_000]}});

    // Dropping a partially stepped job cancels cleanly with no state change.
    let history = (s.undo.len(), s.redo.len());
    let mut canceled = s.prepare_copper_edit_owned(RETRACE_TRACKS, params.clone()).unwrap();
    assert!(!canceled.step(2), "retrace must yield in bounded worker steps");
    drop(canceled);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert_eq!(s.revision(), rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Dry run validates the candidate on the worker but is not effectful and does not publish.
    let mut preview_params = params.clone();
    preview_params["dry_run"] = json!(true);
    let before_preview = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut preview_job = s.prepare_copper_edit_owned(RETRACE_TRACKS, preview_params).unwrap();
    while !preview_job.step(8) {}
    assert!(crate::pin_functions::FULL_PREPARATIONS.get() > before_preview, "dry run validates candidate on worker");
    let prepared_preview = preview_job.take_result().unwrap().unwrap();
    assert!(prepared_preview.is_worker_prepared());
    assert!(!prepared_preview.is_effectful());
    let (preview_rev, preview_report) = s.commit_copper_edit_with_report(prepared_preview).unwrap();
    assert_eq!(preview_rev, rev);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Apply validates once on the worker and publishes without re-running full preparation.
    params["reviewed"] = preview_report.as_ref().unwrap()["retrace_tracks"]["changes"].clone();
    let mut stale_job = s.prepare_copper_edit_owned(RETRACE_TRACKS, params.clone()).unwrap();
    while !stale_job.step(8) {}
    let stale_prepared = stale_job.take_result().unwrap().unwrap();

    let before_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut apply_job = s.prepare_copper_edit_owned(RETRACE_TRACKS, params).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before_worker);
    while !apply_job.step(8) {}
    let after_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    assert!(after_worker > before_worker, "worker must run full candidate validation");
    let prepared = apply_job.take_result().unwrap().unwrap();
    assert!(prepared.is_worker_prepared());
    assert!(prepared.is_effectful());
    let (new_rev, applied_report) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), after_worker, "commit must not re-run full preparation");
    assert_eq!(new_rev, rev + 1);
    assert_eq!(applied_report.unwrap()["retrace_tracks"], preview_report.unwrap()["retrace_tracks"]);
    assert!(chosen.iter().all(|&id| track(&s, id).width_nm == 450_000));

    // A prepared edit from the superseded revision is refused cleanly at commit.
    let applied = s.snapshot().unwrap();
    assert!(matches!(s.commit_copper_edit_with_report(stale_prepared), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &applied));
    assert_eq!((s.undo.len(), s.redo.len()), (history.0 + 1, 0));
    assert_eq!(s.revision(), rev + 1);
}

/// Read-only sessions refuse `pcb.retrace_tracks` on both execute and prepared paths (even on
/// dry run), boards with circular arcs are refused with `unavailable`, and oversized reports
/// or selections above `MAX_SELECTION` are refused without edits.
#[test]
fn retrace_refuses_read_only_non_linear_copper_and_oversized_report() {
    let (mut s, b, l) = fixture(300_000);
    let chosen = add(&mut s, b, l, 200_000, &[(0, 0), (5_000_000, 0)]);

    // Read-only session refuses both execute and prepare_copper_edit, dry_run or apply.
    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(s.snapshot().unwrap());
    let ro_before = ro.snapshot().unwrap();
    let ro_rev = ro.revision();
    for dry_run in [true, false] {
        let params = json!({"board": b, "tracks": chosen, "dry_run": dry_run, "expected_revision": ro_rev});
        assert!(matches!(ro.execute(RETRACE_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert!(matches!(ro.prepare_copper_edit(RETRACE_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert_eq!(ro.revision(), ro_rev);
        assert!(std::sync::Arc::ptr_eq(&ro.snapshot().unwrap(), &ro_before));
    }

    // Selection above MAX_SELECTION is refused without edits.
    let too_many: Vec<Uuid> = (1..=(MAX_SELECTION as u128 + 1)).map(Uuid::from_u128).collect();
    let rev = s.revision();
    let before = s.snapshot().unwrap();
    let cap_params = json!({"board": b, "tracks": too_many, "expected_revision": rev});
    assert!(matches!(s.execute(RETRACE_TRACKS, &cap_params), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Oversized report is refused with CapExceeded on both dry_run and apply.
    for dry_run in [true, false] {
        let mut params = json!({"board": b, "tracks": chosen, "dry_run": true, "expected_revision": rev});
        if !dry_run {
            params["reviewed"] = run(&mut s, &params)["changes"].clone();
            params["dry_run"] = json!(false);
        }
        assert!(matches!(s.retrace_tracks_within(&params, 32), Err(CommandError::CapExceeded(_))));
        assert_eq!(s.revision(), rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }

    // Board containing circular arc copper is refused with Unavailable without edits.
    s.execute(
        crate::board::arc::SET_ARCS,
        &json!({
            "board": b,
            "expected_revision": s.revision(),
            "arcs": [{
                "id": "00000000-0000-0000-0000-000000000001",
                "layer": l,
                "width_nm": 250_000,
                "center": {"x_nm": 20_000_000, "y_nm": 20_000_000},
                "start": {"x_nm": 25_000_000, "y_nm": 20_000_000},
                "end": {"x_nm": 20_000_000, "y_nm": 25_000_000},
                "direction": "clockwise"
            }]
        }),
    )
    .unwrap();
    let arc_before = s.snapshot().unwrap();
    let arc_rev = s.revision();
    let arc_params = json!({"board": b, "tracks": chosen, "expected_revision": arc_rev});
    assert!(matches!(s.execute(RETRACE_TRACKS, &arc_params), Err(CommandError::Unavailable(_))));
    assert!(matches!(s.prepare_copper_edit(RETRACE_TRACKS, &arc_params), Err(CommandError::Unavailable(_))));
    assert_eq!(s.revision(), arc_rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &arc_before));
}

/// Scale regression: retracing and widening the maximum selection (512 tracks) on a 10,000-track
/// board uses the spatial clearance index and completes cleanly without mutating unselected tracks.
#[test]
fn retrace_large_board_uses_spatial_index_without_full_scan() {
    let (mut s, b, l) = fixture(250_000);
    let mut project = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let mut ids = Vec::with_capacity(10_000);
    for n in 0..10_000i64 {
        let x = (-200 + (n % 100) * 4) * 1_000_000;
        let y = (-200 + (n / 100) * 4) * 1_000_000;
        let id = Uuid::from_u128(0x7500_0000 + n as u128);
        ids.push(id);
        board.tracks.push(Track {
            id,
            layer: l,
            width_nm: 200_000,
            start: Point { x_nm: x, y_nm: y },
            end: Point { x_nm: x + 2_000_000, y_nm: y },
            locked: false,
        });
    }
    board.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));

    let chosen = ids[..MAX_SELECTION].to_vec();
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[350_000, 450_000]}});
    let started = std::time::Instant::now();
    let r = run(&mut s, &p);
    let elapsed_ms = started.elapsed().as_millis();
    eprintln!("retrace_large_board: 10000 tracks, {} selected, 2 widen steps -> {} ms", chosen.len(), elapsed_ms);
    assert_eq!(r["changed"], json!(true));
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(r["segments"].as_array().unwrap().len(), MAX_SELECTION);
    assert!(chosen.iter().all(|&id| track(&s, id).width_nm == 450_000));
    assert_eq!(track(&s, ids[MAX_SELECTION]).width_nm, 200_000);
}

/// Add a closed rectangular Board Outline on the board's outline layer.
fn add_outline(s: &mut Session, board: Uuid, x0: i64, y0: i64, x1: i64, y1: i64) {
    let outline = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"board":board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()})).unwrap();
}

/// A board carrying active teardrops is refused with `Unavailable` on both execute and prepared
/// paths (dry run and apply), leaving revision and snapshot unchanged.
#[test]
fn retrace_refuses_board_with_teardrops() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};

    let (mut s, b, l) = fixture(300_000);
    add_outline(&mut s, b, -5_000_000, -5_000_000, 15_000_000, 15_000_000);
    let at = Point { x_nm: 2_000_000, y_nm: 2_000_000 };
    s.apply(ADD_VIA, &json!({"board":b,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let chosen = add(&mut s, b, l, 200_000, &[(2_000_000, 2_000_000), (5_000_000, 2_000_000)]);
    let via = view(&s).vias()[0].id;
    let record = Record {
        id: Uuid::from_u128(0x7ea1),
        via,
        track: chosen[0],
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 90, max_width_nm: None },
    };
    s.apply(EDIT_TEARDROPS, &json!({"board":b,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    assert_eq!(view(&s).teardrops().len(), 1);

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    for dry_run in [true, false] {
        let params = json!({"board": b, "tracks": chosen, "dry_run": dry_run, "expected_revision": rev});
        assert!(matches!(s.execute(RETRACE_TRACKS, &params), Err(CommandError::Unavailable(_))));
        assert!(matches!(s.prepare_copper_edit(RETRACE_TRACKS, &params), Err(CommandError::Unavailable(_))));
        assert_eq!(s.revision(), rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }
}

/// `widen_scope: "whole_track"` refuses a branched selected run without editing the board.
#[test]
fn widen_whole_track_refuses_branched_run() {
    let (mut s, b, l) = fixture(250_000);
    let mut chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0)]);
    chosen.extend(add(&mut s, b, l, 250_000, &[(3_000_000, 0), (3_000_000, 3_000_000)]));
    assert_eq!(chosen.len(), 3);

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    for dry_run in [true, false] {
        let mut p = basic(&s, b, &chosen);
        p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
        p["widen_scope"] = json!("whole_track");
        p["dry_run"] = json!(dry_run);
        let result = s.execute(RETRACE_TRACKS, &p);
        assert!(matches!(&result, Err(CommandError::InvalidParams(msg)) if msg.contains("unbranched")), "{result:?}");
        assert_eq!(s.revision(), rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }
}

/// Both preferred-width retracing and widening stop at the Board Outline edge clearance
/// and report an `outline` stop without a copper blocker.
#[test]
fn retrace_and_widen_stop_at_board_outline() {
    // Default edge clearance is 0.30 mm; centerline at y = 0.50 mm caps width at 0.40 mm.
    let (mut s, b, l) = fixture(500_000);
    add_outline(&mut s, b, -2_000_000, 0, 10_000_000, 10_000_000);
    let chosen = add(&mut s, b, l, 250_000, &[(1_000_000, 500_000), (6_000_000, 500_000)]);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"][0]["preferred_nm"], 500_000);
    assert_eq!(r["narrowed"][0]["retrace_width_nm"], 400_000);
    assert_eq!(r["narrowed"][0]["stop"]["reason"], "outline");
    assert!(r["narrowed"][0]["stop"].get("blocker").is_none());
    assert_eq!(r["segments"][0]["stop"], r["narrowed"][0]["stop"]);
    assert_eq!(track(&s, chosen[0]).width_nm, 400_000);

    // Stepped widening also stops cleanly at the outline edge clearance.
    let (mut s, b, l) = fixture(250_000);
    add_outline(&mut s, b, -2_000_000, 0, 10_000_000, 10_000_000);
    let chosen = add(&mut s, b, l, 250_000, &[(1_000_000, 500_000), (6_000_000, 500_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[350_000, 400_000, 450_000]}});
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(r["segments"][0]["steps_taken_nm"], json!([350_000, 400_000]));
    assert_eq!(r["segments"][0]["stop"]["reason"], "outline");
    assert!(r["segments"][0]["stop"].get("blocker").is_none());
    assert_eq!(track(&s, chosen[0]).width_nm, 400_000);
}

/// Design check totals by kind.
fn counts(s: &mut Session, board: Uuid) -> Value {
    s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap()["design_check"]["counts"].clone()
}

/// The proposal for `params`, which must leave the board and history alone.
fn preview(s: &mut Session, params: &Value) -> Value {
    let (before, history) = (s.snapshot().unwrap(), (s.revision(), s.undo.len()));
    let mut params = params.clone();
    params["dry_run"] = json!(true);
    params["expected_revision"] = json!(s.revision());
    let shown = s.execute(RETRACE_TRACKS, &params).unwrap()["retrace_tracks"].clone();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
    shown
}

/// Apply exactly these reviewed changes.
fn apply(s: &mut Session, params: &Value, reviewed: &Value) -> Result<Value, CommandError> {
    let mut params = params.clone();
    params["dry_run"] = json!(false);
    params["expected_revision"] = json!(s.revision());
    params["reviewed"] = reviewed.clone();
    s.execute(RETRACE_TRACKS, &params).map(|result| result["retrace_tracks"].clone())
}

/// The report row of one track.
fn segment(report: &Value, id: Uuid) -> &Value {
    report["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap()
}

/// Apply the whole proposal and check what every retrace promises: no new finding, nothing left
/// to do on a repeat, and one Undo step.
fn apply_and_undo(s: &mut Session, board: Uuid, params: &Value) -> Value {
    let (before, findings) = (view(s).tracks().to_vec(), counts(s, board));
    let shown = preview(s, params);
    let undo = s.undo.len();
    assert_eq!(apply(s, params, &shown["changes"]).unwrap(), shown);
    assert_eq!(s.undo.len(), undo + 1);
    assert_eq!(counts(s, board), findings, "{shown}");
    let repeat = preview(s, params);
    assert_eq!(repeat["changed"], false, "{repeat}");
    assert_eq!(repeat["changes"], json!({}), "{repeat}");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(s).tracks(), before);
    shown
}

/// A track that no width suits keeps its original one and names what blocks it, while another
/// selected track is still retraced: a contact a narrowing would lose, spacing that is already
/// too small, and a joined land below the minimum width.
#[test]
fn retrace_holds_tracks_without_a_legal_width_and_continues_with_the_others() {
    // Shrinking a 0.60 mm track to 0.25 mm would lose a branch touching at y = 0.35 mm.
    let (mut s, b, l) = fixture(250_000);
    let held = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    let branch = add(&mut s, b, l, 200_000, &[(2_000_000, 350_000), (2_000_000, 2_000_000)])[0];
    let free = add(&mut s, b, l, 600_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    let params = basic(&s, b, &[held, free]);
    let shown = apply_and_undo(&mut s, b, &params);
    assert_eq!(segment(&shown, held)["new_width_nm"], 600_000);
    assert_eq!(segment(&shown, held)["stop"], json!({"reason":"attachment","blocker":branch}));
    assert_eq!(segment(&shown, free)["new_width_nm"], 250_000);

    // Two 0.20 mm tracks at 0.30 mm pitch are 0.10 mm apart, under the 0.13 mm rule.
    let (mut s, b, l) = fixture(300_000);
    let held = add(&mut s, b, l, 200_000, &[(0, 0), (5_000_000, 0)])[0];
    let blocker = add(&mut s, b, l, 200_000, &[(0, 300_000), (5_000_000, 300_000)])[0];
    let free = add(&mut s, b, l, 200_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    for (match_preferred, largest_fit) in [(false, false), (false, true), (true, false), (true, true)] {
        let params = json!({"board":b,"tracks":[held, free],"match_preferred":match_preferred,"largest_fit":largest_fit});
        let shown = apply_and_undo(&mut s, b, &params);
        let stop = json!({"reason":"clearance","blocker":blocker});
        assert_eq!(segment(&shown, held)["old_width_nm"], 200_000);
        assert_eq!(segment(&shown, held)["requested_width_nm"], 300_000);
        assert_eq!(segment(&shown, held)["new_width_nm"], 200_000);
        assert_eq!(segment(&shown, held)["stop"], stop, "{shown}");
        assert_eq!(segment(&shown, free)["new_width_nm"], 300_000);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1);
        let limited = if largest_fit { json!([{"track":held,"preferred_nm":300_000,"retrace_width_nm":200_000,"stop":stop}]) } else { json!([]) };
        assert_eq!(shown["narrowed"], limited);
    }

    // A joined 0.50 mm via land is below a 0.60 mm minimum width.
    let (mut s, b, l) = fixture(500_000);
    let held = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)])[0];
    let free = add(&mut s, b, l, 250_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    s.apply(ADD_VIA, &json!({"board":b,"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000,"expected_revision":s.revision()}))
        .unwrap();
    let via = view(&s).vias()[0].id;
    let stricter = RuleValues { min_track_width_nm: 600_000, preferred_track_width_nm: 700_000, clearance_nm: 130_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":stricter})).unwrap();
    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":[held, free],"largest_fit":largest_fit});
        let shown = preview(&mut s, &params);
        assert_eq!(segment(&shown, held)["new_width_nm"], 250_000);
        assert_eq!(segment(&shown, held)["stop"], json!({"reason":"pad_limit","blocker":via}));
        assert_eq!(segment(&shown, free)["new_width_nm"], 700_000);
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!((track(&s, held).width_nm, track(&s, free).width_nm), (250_000, 700_000));
        s.apply("edit.undo", &json!({})).unwrap();
    }
}

/// Both preferred widths together would open the junction. Only the trunk has to stay wide:
/// the branch can still grow to the preferred width against the restored trunk.
#[test]
fn retrace_keeps_growth_when_a_shrink_would_open_the_junction() {
    use crate::board::geometry::Contour;
    let (mut s, b, l) = fixture(300_000);
    let trunk = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    let branch = add(&mut s, b, l, 200_000, &[(2_000_000, 350_000), (2_000_000, 2_000_000)])[0];
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    let connected = |s: &Session| copper(track(s, trunk)).touches(&copper(track(s, branch)));
    assert!(connected(&s));
    let before = view(&s).tracks().to_vec();
    let findings = counts(&mut s, b);
    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":[trunk,branch],"match_preferred":true,"largest_fit":largest_fit});
        let shown = preview(&mut s, &params);
        assert_eq!(segment(&shown, trunk)["stop"], json!({"reason":"attachment","blocker":branch}), "{shown}");
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1);
        assert_eq!(shown["changes"][branch.to_string()]["new_width_nm"], 300_000);
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!([trunk, branch].map(|id| track(&s, id).width_nm), [600_000, 300_000]);
        assert!(connected(&s));
        assert_eq!(counts(&mut s, b), findings);
        assert_eq!(preview(&mut s, &params)["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
    }
}

/// Two selected neighbours: the one that cannot narrow keeps its width, and the other is planned
/// against that width rather than against the narrower one first tried.
#[test]
fn retrace_plans_neighbours_again_around_a_held_track() {
    let (mut s, b, l) = fixture(400_000);
    let held = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    add(&mut s, b, l, 200_000, &[(2_000_000, -350_000), (2_000_000, -2_000_000)]);
    // 0.63 mm pitch: 0.20 mm beside 0.60 mm copper leaves 0.23 mm.
    let near = add(&mut s, b, l, 200_000, &[(0, 630_000), (5_000_000, 630_000)])[0];
    let params = basic(&s, b, &[held, near]);
    let shown = apply_and_undo(&mut s, b, &params);
    assert_eq!(segment(&shown, held)["stop"]["reason"], "attachment");
    assert_eq!(segment(&shown, near)["new_width_nm"], 400_000);

    let (mut s, b, l) = fixture(400_000);
    let held = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    add(&mut s, b, l, 200_000, &[(2_000_000, -350_000), (2_000_000, -2_000_000)]);
    let near = add(&mut s, b, l, 200_000, &[(0, 580_000), (5_000_000, 580_000)])[0];
    let params = basic(&s, b, &[held, near]);
    let shown = apply_and_undo(&mut s, b, &params);
    assert_eq!(segment(&shown, held)["new_width_nm"], 600_000);
    assert_eq!(segment(&shown, near)["new_width_nm"], 300_000, "0.58 - 0.30 - 0.13 mm leaves a 0.15 mm half width");
    assert_eq!(segment(&shown, near)["stop"], json!({"reason":"clearance","blocker":held}));
}

/// Save a hole-to-copper minimum beside the fixture's rules.
fn hole_rule(s: &mut Session, board: Uuid, hole_to_copper_nm: i64) {
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
    let params = json!({"board":board,"expected_revision":s.revision(),"rules":rules,"hole_spacing":{"hole_to_copper_nm":hole_to_copper_nm}});
    s.apply(SET_RULES, &params).unwrap();
}

/// Retrace `near`, which the hole `hole` limits to `fits`, together with a free track, in the
/// exact and the partial mode, as a whole and as a reviewed subset.
fn assert_hole_limits(s: &mut Session, b: Uuid, near: Uuid, free: Uuid, hole: &str, fits: i64) {
    let stop = json!({"reason":"hole_to_copper","blocker":hole});
    for (largest_fit, width) in [(false, 200_000), (true, fits)] {
        let params = json!({"board":b,"tracks":[near, free],"largest_fit":largest_fit});
        let shown = apply_and_undo(s, b, &params);
        assert_eq!(segment(&shown, near)["new_width_nm"], width, "{shown}");
        assert_eq!(segment(&shown, near)["stop"], stop, "{shown}");
        assert_eq!(segment(&shown, free)["new_width_nm"], 300_000, "{shown}");
    }
    // Only the limited track, as a reviewed subset.
    let findings = counts(s, b);
    let params = json!({"board":b,"tracks":[near, free],"largest_fit":true});
    let mut subset = preview(s, &params)["changes"].clone();
    subset.as_object_mut().unwrap().remove(&free.to_string()).unwrap();
    let applied = apply(s, &params, &subset).unwrap();
    assert_eq!(segment(&applied, free)["stop"]["reason"], "excluded");
    assert_eq!((track(s, near).width_nm, track(s, free).width_nm), (fits, 200_000));
    assert_eq!(counts(s, b), findings);
}

/// A foreign via 0.60/0.30 mm whose center is 0.59 mm from the track: 0.30 mm of copper keeps
/// the 0.13 mm clearance to the land but comes within 0.29 mm of the hole, under a 0.30 mm rule.
#[test]
fn retrace_stops_at_the_hole_to_copper_rule_of_a_via() {
    let (mut s, b, l) = fixture(300_000);
    let near = add(&mut s, b, l, 200_000, &[(0, 0), (5_000_000, 0)])[0];
    let free = add(&mut s, b, l, 200_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    let at = json!({"x_nm":2_500_000,"y_nm":590_000});
    s.apply(ADD_VIA, &json!({"board":b,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias()[0].id.to_string();
    let params = json!({"board":b,"tracks":[near, free]});
    assert_eq!(segment(&preview(&mut s, &params), near)["new_width_nm"], 300_000, "no hole rule yet");
    hole_rule(&mut s, b, 300_000);
    assert_hole_limits(&mut s, b, near, free, &via, 280_000);
}

/// The rule holds for a non-plated hole too, which the report names by its opening.
#[test]
fn retrace_stops_at_the_hole_to_copper_rule_of_a_non_plated_hole() {
    let mut s = crate::board::drc::tests::mixed_holes_board(true);
    let b = view(&s).target.board;
    let l = super::tests::copper_layers(&s)[0];
    // The 0.40 mm hole has its center at (7, 8) mm.
    let near = add(&mut s, b, l, 200_000, &[(6_700_000, 8_610_000), (7_300_000, 8_610_000)])[0];
    let free = add(&mut s, b, l, 200_000, &[(0, 30_000_000), (5_000_000, 30_000_000)])[0];
    hole_rule(&mut s, b, 300_000);
    let hole = format!("{}:npth:1", view(&s).footprints().next().unwrap().id);
    assert_hole_limits(&mut s, b, near, free, &hole, 220_000);
}

/// Build a board with one footprint whose pad 1 sits at `(0, 0)` with the requested shape, size,
/// corner radius and footprint rotation, plus a 0.25 mm track leaving `(0, 0)` along `+X`.
fn fixture_with_pad(
    preferred: i64,
    size: (i64, i64),
    shape: PadShape,
    corner_radius_nm: i64,
    rotation: u16,
) -> (Session, Uuid, Uuid, Vec<Uuid>, String) {
    let (mut s, b, l) = fixture(preferred);
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut snapshot = s.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    physical.footprints_mut()[0].rotation = rotation;
    let key = physical.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
    definition.format = CURRENT_FORMAT.into();
    let pad1 = definition.pads.iter_mut().find(|pad| pad.number == "1").unwrap();
    pad1.center = Point { x_nm: 0, y_nm: 0 };
    pad1.width_nm = size.0;
    pad1.height_nm = size.1;
    pad1.rotation = 0;
    pad1.corner_radius_nm = corner_radius_nm;
    pad1.shape = shape;
    if pad1.shape.is_polygon() {
        pad1.update_polygon_envelope();
    }
    let pad2 = definition.pads.iter_mut().find(|pad| pad.number == "2").unwrap();
    pad2.center = Point { x_nm: 10_000_000, y_nm: 0 };
    assert!(definition.validate().is_ok(), "{:?}", definition.validate());
    s.open_snapshot(snapshot);
    let pad_name = format!("{}:1", view(&s).footprints().next().unwrap().id);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    (s, b, l, chosen, pad_name)
}

/// Plain retrace and stepped widening compute accurate non-zero `land_cap` values for filled,
/// rotated, concave, and stroked `PadShape::Polygon` pads.
#[test]
fn retrace_and_widen_respect_polygon_pad_land_cap() {
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };

    // Filled 0.60 mm x 1.20 mm polygon pad (stroke_nm == 0): plain retrace succeeds and widening caps at 0.60 mm.
    let rect_poly = PadShape::Polygon {
        points: [pt(-300_000, -600_000), pt(300_000, -600_000), pt(300_000, 600_000), pt(-300_000, 600_000)].into(),
        stroke_nm: 0,
    };
    let (mut s, b, l, chosen, pad_name) = fixture_with_pad(300_000, (600_000, 1_200_000), rect_poly, 0, 0);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(track(&s, chosen[0]).width_nm, 300_000);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 600_000, 800_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 600_000);
    assert_eq!(rw["segments"][0]["steps_taken_nm"], json!([400_000, 600_000]));
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");
    assert_eq!(rw["segments"][0]["stop"]["blocker"], pad_name);

    // 45-degree rotated 0.60 mm x 2.00 mm filled polygon pad stays capped near 0.60 mm (not the ~1.84 mm AABB).
    let long_poly = PadShape::Polygon {
        points: [pt(-300_000, -1_000_000), pt(300_000, -1_000_000), pt(300_000, 1_000_000), pt(-300_000, 1_000_000)].into(),
        stroke_nm: 0,
    };
    let (mut s, b, l, chosen, _) = fixture_with_pad(300_000, (600_000, 2_000_000), long_poly, 0, 45);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 500_000, 700_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 500_000);
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");

    // Concave filled L-shape polygon pad (hull breadth ~0.99 mm): plain retrace succeeds and widening caps under 1.10 mm.
    let l_points = [(-300_000, -300_000), (700_000, -300_000), (700_000, 100_000), (100_000, 100_000), (100_000, 700_000), (-300_000, 700_000)]
        .map(|(x, y)| pt(x, y));
    let l_poly = PadShape::Polygon { points: l_points.into(), stroke_nm: 0 };
    let (mut s, b, l, chosen, _) = fixture_with_pad(300_000, (1_400_000, 1_400_000), l_poly, 0, 0);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(track(&s, chosen[0]).width_nm, 300_000);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[600_000, 900_000, 1_100_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 900_000);
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");

    // Stroked convex polygon pad: 0.40 mm x 1.00 mm core + 0.20 mm stroke = 0.60 mm physical width.
    let stroked_poly = PadShape::Polygon {
        points: [pt(-200_000, -500_000), pt(200_000, -500_000), pt(200_000, 500_000), pt(-200_000, 500_000)].into(),
        stroke_nm: 200_000,
    };
    let (mut s, b, l, chosen, _) = fixture_with_pad(300_000, (600_000, 1_200_000), stroked_poly, 0, 0);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(track(&s, chosen[0]).width_nm, 300_000);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 600_000, 700_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 600_000);
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");
}

/// Plain retrace and stepped widening compute accurate non-zero `land_cap` values for all
/// analytic-material pads (`ChamferedRectangle`, `Trapezoid`, `Compound`) and compact-core pads.
#[test]
fn retrace_and_widen_respect_analytic_and_compact_pad_land_caps() {
    let cases = [
        (
            "chamfered",
            (600_000, 1_200_000),
            PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 200_000, chamfered: [true, false, true, false], offset_nm: 0 },
            0,
            0,
        ),
        (
            "chamfered-45deg",
            (600_000, 2_000_000),
            PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 150_000, chamfered: [true, true, false, false], offset_nm: 0 },
            0,
            45,
        ),
        ("trapezoid-30deg", (1_000_000, 600_000), PadShape::Trapezoid { delta_nm: [0, 200_000], offset_nm: 0 }, 0, 30),
        (
            "compound",
            (200_000, 200_000),
            PadShape::Compound {
                geometry: Arc::new(CompoundPad {
                    anchor: Anchor::Circle,
                    primitives: vec![Primitive::Circle {
                        center: Point { x_nm: 0, y_nm: 0 },
                        end: Point { x_nm: 300_000, y_nm: 0 },
                        stroke_nm: 0,
                        filled: true,
                    }],
                }),
                offset_nm: 0,
                paste_anchor_height_nm: None,
            },
            0,
            0,
        ),
        ("circle", (600_000, 600_000), PadShape::Circle, 0, 0),
        ("oval", (600_000, 1_200_000), PadShape::Oval, 0, 0),
        ("rectangle", (600_000, 1_200_000), PadShape::Rectangle, 0, 0),
        ("rounded-rectangle", (600_000, 1_200_000), PadShape::RoundedRectangle, 100_000, 0),
    ];

    for (label, size, shape, corner_radius_nm, rotation) in cases {
        let (mut s, b, l, chosen, pad_name) = fixture_with_pad(300_000, size, shape, corner_radius_nm, rotation);
        // Plain retrace without widen succeeds on every pad shape.
        let p = basic(&s, b, &chosen);
        let r = run(&mut s, &p);
        assert_eq!(r["narrowed"], json!([]), "{label}: {r}");
        assert_eq!(track(&s, chosen[0]).width_nm, 300_000, "{label}");

        // Stepped widening reaches 0.60 mm and stops at 0.70 mm with pad_limit on the joined pad.
        let mut pw = basic(&s, b, &chosen);
        pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 600_000, 700_000]}});
        let rw = run(&mut s, &pw);
        assert_eq!(track(&s, chosen[0]).width_nm, 600_000, "{label}: {rw}");
        assert_eq!(rw["segments"][0]["steps_taken_nm"], json!([400_000, 600_000]), "{label}: {rw}");
        assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit", "{label}: {rw}");
        assert_eq!(rw["segments"][0]["stop"]["blocker"], pad_name, "{label}: {rw}");
    }
}

/// Two same-net vias in opposite ends of a 2 mm front-copper zone strip, matching the
/// `straighten::tests` bridge pattern.
fn zone_bridge_fixture(preferred: i64) -> (Session, Uuid, Uuid, Uuid, Vec<Uuid>) {
    let mut s = super::tests::routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let board = view(&s).target.board;
    let [front, back] = super::tests::copper_layers(&s)[..] else { panic!("two copper layers") };
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: preferred, clearance_nm: 130_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":rules})).unwrap();
    let (_, _, target) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let mut vias = Vec::new();
    for x_nm in [0, 20_000_000] {
        let before: Vec<_> = view(&s).vias().iter().map(|via| via.id).collect();
        let via = json!({"at":{"x_nm":x_nm,"y_nm":40_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()});
        s.apply(ADD_VIA, &via).unwrap();
        vias.extend(view(&s).vias().iter().filter(|via| !before.contains(&via.id)).map(|via| via.id));
    }
    s.apply(crate::SET_VIA_NET, &json!({"vias":vias,"target":target,"expected_revision":s.revision()})).unwrap();
    let outline = [
        Point { x_nm: -2_000_000, y_nm: 39_000_000 },
        Point { x_nm: 22_000_000, y_nm: 39_000_000 },
        Point { x_nm: 22_000_000, y_nm: 41_000_000 },
        Point { x_nm: -2_000_000, y_nm: 41_000_000 },
    ];
    s.apply(crate::board::zones::ADD_ZONE, &json!({"layer":front,"target":target,"points":outline,"expected_revision":s.revision()})).unwrap();
    (s, board, front, back, vias)
}

/// The same board with another width for one track.
fn with_width(s: &Session, id: Uuid, width_nm: i64) -> Session {
    let mut project = s.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    board.tracks.iter_mut().find(|track| track.id == id).unwrap().width_nm = width_nm;
    let mut trial = Session::default();
    trial.open_snapshot(project);
    trial
}

/// The preview through the browser worker, which makes the fills outside the UI thread, and how
/// many fills it asked for.
fn browser_preview(s: &mut Session, params: &Value) -> (Value, usize) {
    let mut params = params.clone();
    params["dry_run"] = json!(true);
    params["expected_revision"] = json!(s.revision());
    let mut job = s.prepare_copper_edit(RETRACE_TRACKS, &params).unwrap();
    assert!(job.browser_fill_request().is_none());
    let mut fills = 0;
    while !job.step(64) {
        if let Some(request) = job.next_browser_fill_request() {
            fills += 1;
            job.accept_browser_fill(&crate::board::fill::worker::execute(&request)).unwrap();
        }
    }
    let prepared = job.take_result().unwrap().unwrap();
    let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    (report.unwrap()["retrace_tracks"].clone(), fills)
}

/// A width that would sever or join a zone-only connection is not among the proposed changes, so
/// a request that claims it was reviewed is refused without edits.
fn assert_not_reviewable(s: &mut Session, params: &Value, id: Uuid, widths: [i64; 2]) {
    let (before, history) = (s.snapshot().unwrap(), (s.revision(), s.undo.len()));
    let change = json!({"revision":s.revision(),"old_width_nm":widths[0],"requested_width_nm":widths[1],"new_width_nm":widths[1]});
    let refused = apply(s, params, &json!({(id.to_string()): change}));
    assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains("current preview")), "{refused:?}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
}

/// A foreign track that ends across most of a narrow zone neck keeps its width, or takes the
/// largest that leaves the neck whole, when its full width would sever the zone-only connection
/// between distant vias. The report names the zone, also through the browser worker. Once an
/// alternate connection exists it takes the full width, and Undo restores the original one.
#[test]
fn retrace_stops_before_severing_zone_bridge_until_alternate_path_exists() {
    let (mut s, b, front, back, vias) = zone_bridge_fixture(800_000);
    let zone = view(&s).zones()[0].id;
    let ids = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 40_500_000)]);
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));

    let stop = json!({"reason":"zone_connectivity","blocker":zone});
    let exact = json!({"board":b,"tracks":ids});
    let shown = preview(&mut s, &exact);
    assert_eq!(shown["changed"], false, "{shown}");
    assert_eq!(segment(&shown, ids[0])["requested_width_nm"], 800_000);
    assert_eq!(segment(&shown, ids[0])["new_width_nm"], 200_000);
    assert_eq!(segment(&shown, ids[0])["stop"], stop, "{shown}");
    let (worker, fills) = browser_preview(&mut s, &exact);
    assert_eq!(worker, shown);
    assert!(fills >= 2, "expected before/after worker fills, got {fills}");

    let partial = json!({"board":b,"tracks":ids,"largest_fit":true});
    let shown = apply_and_undo(&mut s, b, &partial);
    let width = segment(&shown, ids[0])["new_width_nm"].as_i64().unwrap();
    assert!((200_001..800_000).contains(&width), "{shown}");
    assert_eq!(segment(&shown, ids[0])["stop"], stop, "{shown}");
    for (width_nm, whole) in [(width, true), (width + 1, false)] {
        let trial = with_width(&s, ids[0], width_nm);
        assert_eq!(joined(&trial), whole, "{width_nm}");
    }
    assert_not_reviewable(&mut s, &exact, ids[0], [200_000, 800_000]);

    // Add an alternate back-copper path between the two vias: widening now keeps connectivity.
    add(&mut s, b, back, 200_000, &[(0, 40_000_000), (20_000_000, 40_000_000)]);
    let rev_before = s.revision();
    let undo_before = s.undo.len();
    let preview = json!({"board":b,"tracks":ids,"dry_run":true,"expected_revision":rev_before});
    let shown = s.execute(RETRACE_TRACKS, &preview).unwrap()["retrace_tracks"].clone();
    assert_eq!(shown["changed"], true, "{shown}");
    assert_eq!(shown["segments"][0]["new_width_nm"], 800_000, "{shown}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before, undo_before));

    let apply = json!({"board":b,"tracks":ids,"dry_run":false,"reviewed":shown["changes"],"expected_revision":rev_before});
    let applied = s.execute(RETRACE_TRACKS, &apply).unwrap()["retrace_tracks"].clone();
    assert_eq!(applied, shown);
    assert_eq!((s.revision(), s.undo.len()), (rev_before + 1, undo_before + 1));
    assert_eq!(track(&s, ids[0]).width_nm, 800_000);
    assert!(joined(&s));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(track(&s, ids[0]).width_nm, 200_000);
    assert!(joined(&s));
}

/// The lower tip grows first in physical order, but the upper tip's shrink makes room for
/// more copper. The last usable nanometre is measured with both changes installed.
#[test]
fn retrace_largest_fit_uses_the_space_freed_by_a_later_shrink() {
    let (mut s, b, front, _, vias) = zone_bridge_fixture(1_000_000);
    let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
    let grow = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));
    assert!(!joined(&with_width(&s, grow, 700_000)));
    let params = json!({"board":b,"tracks":[shrink, grow],"match_preferred":true,"largest_fit":true});
    let shown = preview(&mut s, &params);
    let width = segment(&shown, grow)["new_width_nm"].as_i64().unwrap();
    assert!((700_000..1_000_000).contains(&width), "{shown}");
    assert_eq!(segment(&shown, grow)["stop"], json!({"reason":"zone_connectivity","blocker":view(&s).zones()[0].id}));
    let before = view(&s).tracks().to_vec();
    let history = (s.revision(), s.undo.len());
    let baseline = counts(&mut s, b);
    assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
    assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
    assert_eq!([grow, shrink].map(|id| track(&s, id).width_nm), [width, 1_000_000]);
    assert!(joined(&s));
    assert!(!joined(&with_width(&s, grow, width + 1)));
    assert_eq!(counts(&mut s, b), baseline);
    assert_eq!(preview(&mut s, &params)["changes"], json!({}));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).tracks(), before);
}

/// The branch can shrink to 1 mm only once its supporting track grows to at least 0.70 mm.
/// The prefix without the upper shrink cuts the zone even at that supporting width.
#[test]
fn retrace_largest_fit_replans_dependent_shrink_after_zone_recovery() {
    use crate::board::geometry::Contour;
    let (mut s, b, front, _, vias) = zone_bridge_fixture(1_000_000);
    let branch = add(&mut s, b, front, 1_600_000, &[(7_000_000, 36_000_000), (9_150_000, 36_000_000)])[0];
    let grow = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
    let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    let contact = |s: &Session| copper(track(s, branch)).touches(&copper(track(s, grow)));
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(contact(&s) && joined(&s));
    assert!(!contact(&with_width(&s, branch, 1_000_000)));
    assert!(!joined(&with_width(&s, grow, 700_000)));
    let pair = preview(&mut s, &json!({"board":b,"tracks":[grow, shrink],"match_preferred":true,"largest_fit":true}));
    let maximum = segment(&pair, grow)["new_width_nm"].as_i64().unwrap();
    assert!((700_000..1_000_000).contains(&maximum), "{pair}");
    let before = view(&s).tracks().to_vec();
    let drc = counts(&mut s, b);
    for ids in [[branch, grow, shrink], [shrink, grow, branch]] {
        let params = json!({"board":b,"tracks":ids,"match_preferred":true,"largest_fit":true});
        let history = (s.revision(), s.undo.len());
        let shown = preview(&mut s, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 3, "{shown}");
        assert_eq!(segment(&shown, branch)["stop"]["reason"], "last_step", "{shown}");
        assert_eq!(segment(&shown, branch)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, grow)["stop"], json!({"reason":"zone_connectivity","blocker":view(&s).zones()[0].id}));
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([branch, grow, shrink].map(|id| track(&s, id).width_nm), [1_000_000, maximum, 1_000_000]);
        assert!(contact(&s) && joined(&s));
        assert!(!joined(&with_width(&s, grow, maximum + 1)));
        assert_eq!(counts(&mut s, b), drc);
        assert_eq!(preview(&mut s, &params)["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
        assert!(contact(&s) && joined(&s));
    }
}

/// A full preview that both shrinks one foreign track and widens another across a zone neck
/// keeps the pour connected, so preview succeeds; submitting a reviewed subset that keeps only
/// the widening and excludes the shrink severs the neck and must be refused without edits.
#[test]
fn retrace_refuses_reviewed_subset_that_severs_zone_bridge() {
    let (mut s, b, front, _back, vias) = zone_bridge_fixture(700_000);
    let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
    let widen = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));

    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    let preview_params = json!({"board":b,"tracks":[shrink, widen],"match_preferred":true,"dry_run":true,"expected_revision":s.revision()});
    let preview = s.execute(RETRACE_TRACKS, &preview_params).unwrap()["retrace_tracks"].clone();
    assert_eq!(preview["changed"], true, "{preview}");
    let changes = preview["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 2, "{preview}");
    assert_eq!(changes[&shrink.to_string()]["new_width_nm"], 700_000);
    assert_eq!(changes[&widen.to_string()]["new_width_nm"], 700_000);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Excluding the shrink leaves only the widening: direct clearance holds, but refill splits the zone.
    let subset = json!({(widen.to_string()): changes[&widen.to_string()]});
    let unsafe_apply =
        json!({"board":b,"tracks":[shrink, widen],"match_preferred":true,"dry_run":false,"reviewed":subset,"expected_revision":s.revision()});
    assert!(
        matches!(s.execute(RETRACE_TRACKS, &unsafe_apply), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")),
        "reviewed subset that severs a zone bridge must be refused"
    );
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Applying the full reviewed set keeps both vias joined in one Undo step.
    let safe_apply = json!({
        "board": b,
        "tracks": [shrink, widen],
        "match_preferred": true,
        "dry_run": false,
        "reviewed": preview["changes"],
        "expected_revision": s.revision(),
    });
    let applied = s.execute(RETRACE_TRACKS, &safe_apply).unwrap()["retrace_tracks"].clone();
    assert_eq!(applied["changed"], true, "{applied}");
    assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
    assert_eq!(track(&s, shrink).width_nm, 700_000);
    assert_eq!(track(&s, widen).width_nm, 700_000);
    assert!(joined(&s));
}

/// An optional widening step that severs a zone bridge must be rolled back relative to the
/// whole-board-safe retraced widths rather than sacrificing a legal preferred growth.
#[test]
fn retrace_optional_step_does_not_sacrifice_preferred_width_across_zone_bridge() {
    for reverse in [false, true] {
        let (mut s, b, front, _back, vias) = zone_bridge_fixture(700_000);
        let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
        let grow = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
        let joined = |s: &Session| {
            let fill = crate::board::fill::compute(view(s)).unwrap();
            fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
        };
        assert!(joined(&s));
        let before_drc = s.execute(crate::CHECK_DESIGN, &json!({"board": b})).unwrap()["design_check"]["counts"].clone();
        let history = (s.revision(), s.undo.len());
        let order = if reverse { [grow, shrink] } else { [shrink, grow] };
        let params = json!({
            "board": b,
            "tracks": order,
            "match_preferred": true,
            "widen": {"steps_nm": {(front.to_string()): [1_000_000]}},
        });
        let shown = preview(&mut s, &params);
        assert_eq!(shown["changed"], true, "{shown}");
        let grow_row = segment(&shown, grow);
        let shrink_row = segment(&shown, shrink);
        assert!(grow_row["new_width_nm"].as_i64().unwrap() >= 700_000, "{shown}");
        assert!(shrink_row["new_width_nm"].as_i64().unwrap() >= 700_000, "{shown}");
        assert!(
            grow_row["stop"]["reason"] == "zone_connectivity" || shrink_row["stop"]["reason"] == "zone_connectivity",
            "expected zone_connectivity stop on blocked step: {shown}"
        );

        let apply_params = json!({
            "board": b,
            "tracks": order,
            "match_preferred": true,
            "widen": {"steps_nm": {(front.to_string()): [1_000_000]}},
            "dry_run": false,
            "reviewed": shown["changes"],
            "expected_revision": s.revision(),
        });
        let applied = s.execute(RETRACE_TRACKS, &apply_params).unwrap()["retrace_tracks"].clone();
        assert_eq!(applied["changed"], true, "{applied}");
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert!(track(&s, grow).width_nm >= 700_000);
        assert!(track(&s, shrink).width_nm >= 700_000);
        assert!(joined(&s));
        assert_eq!(s.execute(crate::CHECK_DESIGN, &json!({"board": b})).unwrap()["design_check"]["counts"], before_drc);

        // Repeat must be a no-op.
        let repeat = preview(&mut s, &params);
        assert_eq!(repeat["changed"], false, "{repeat}");
        assert_eq!(repeat["changes"], json!({}));

        // One Undo restores both tracks.
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(track(&s, grow).width_nm, 200_000);
        assert_eq!(track(&s, shrink).width_nm, 1_400_000);
        assert!(joined(&s));
    }
}

/// When two opposing sites can sever the same zone bridge, prefix isolation may initially omit
/// a later compensating shrink. Retrying exact candidates against the surviving safe set lets
/// the compensated growth reach preferred width on the first apply while only the uncompensated
/// site stops on `zone_connectivity`.
#[test]
fn retrace_exact_recovers_compensated_growth_across_dual_zone_necks() {
    for reverse in [false, true] {
        let (mut s, b, front, _back, vias) = zone_bridge_fixture(700_000);
        let zone = view(&s).zones()[0].id;
        let g10 = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
        let s10 = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
        let g15 = add(&mut s, b, front, 200_000, &[(15_000_000, 35_000_000), (15_000_000, 39_950_000)])[0];
        let s15 = add(&mut s, b, front, 1_400_000, &[(15_000_000, 45_000_000), (15_000_000, 41_250_000)])[0];
        let joined = |s: &Session| {
            let fill = crate::board::fill::compute(view(s)).unwrap();
            fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
        };
        assert!(joined(&s));
        let before_drc = s.execute(crate::CHECK_DESIGN, &json!({"board": b})).unwrap()["design_check"]["counts"].clone();
        let history = (s.revision(), s.undo.len());
        let order = if reverse { [g15, s10, g10] } else { [g10, s10, g15] };
        let params = json!({"board": b, "tracks": order, "match_preferred": true});

        let shown = preview(&mut s, &params);
        assert_eq!(shown["changed"], true, "order {reverse}: {shown}");
        assert_eq!(segment(&shown, g10)["new_width_nm"], 700_000, "{shown}");
        assert_eq!(segment(&shown, s10)["new_width_nm"], 700_000, "{shown}");
        assert_eq!(segment(&shown, g15)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, g15)["stop"], json!({"reason": "zone_connectivity", "blocker": zone}), "{shown}");
        assert_eq!(shown["changes"].as_object().unwrap().len(), 2, "{shown}");

        let applied = apply(&mut s, &params, &shown["changes"]).unwrap();
        assert_eq!(applied, shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([g10, s10, g15, s15].map(|id| track(&s, id).width_nm), [700_000, 700_000, 200_000, 1_400_000]);
        assert!(joined(&s));
        assert_eq!(s.execute(crate::CHECK_DESIGN, &json!({"board": b})).unwrap()["design_check"]["counts"], before_drc);

        let repeat = preview(&mut s, &params);
        assert_eq!(repeat["changed"], false, "{repeat}");
        assert_eq!(repeat["changes"], json!({}));

        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([g10, s10, g15, s15].map(|id| track(&s, id).width_nm), [200_000, 1_400_000, 200_000, 1_400_000]);
        assert!(joined(&s));
    }
}

/// The zone check first holds `grow`, because the compensating shrink comes later in physical
/// order. `grow` needs `x` to shrink, `x` needs `y` to grow, `y` needs `z` to shrink and `z` needs
/// `grow`: once the zone stop is gone, none of the four fits alone, but all fit together. They must
/// reach the rule width on the first apply, so that a second run finds nothing.
#[test]
fn retrace_recovers_dependent_cycle_after_zone_stop_disappears() {
    use crate::board::geometry::Contour;
    let (mut s, b, front, _, vias) = zone_bridge_fixture(700_000);
    let zone = view(&s).zones()[0].id;
    let grow = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
    let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
    let blocked = add(&mut s, b, front, 200_000, &[(15_000_000, 35_000_000), (15_000_000, 39_950_000)])[0];
    add(&mut s, b, front, 1_400_000, &[(15_000_000, 45_000_000), (15_000_000, 41_250_000)]);
    let x = add(&mut s, b, front, 1_200_000, &[(6_000_000, 35_500_000), (9_000_000, 35_500_000)])[0];
    let y = add(&mut s, b, front, 200_000, &[(7_000_000, 36_100_000), (7_000_000, 38_000_000)])[0];
    let z = add(&mut s, b, front, 1_200_000, &[(8_000_000, 37_500_000), (9_400_000, 37_500_000)])[0];
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    let touch = |s: &Session, a: Uuid, b: Uuid| copper(track(s, a)).touches(&copper(track(s, b)));
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    let connected = |s: &Session| touch(s, x, y) && touch(s, z, grow) && joined(s);
    assert!(connected(&s));
    assert!(!touch(&with_width(&s, x, 700_000), x, y) && !touch(&with_width(&s, z, 700_000), z, grow));
    let before = view(&s).tracks().to_vec();
    let drc = counts(&mut s, b);
    let cycle = [grow, shrink, x, y, z];
    for largest_fit in [false, true] {
        for ids in [[grow, shrink, blocked, x, y, z], [z, y, x, blocked, shrink, grow]] {
            let params = json!({"board":b,"tracks":ids,"match_preferred":true,"largest_fit":largest_fit});
            let history = (s.revision(), s.undo.len());
            let shown = preview(&mut s, &params);
            for id in cycle {
                assert_eq!(segment(&shown, id)["old_width_nm"], before.iter().find(|t| t.id == id).unwrap().width_nm, "{shown}");
                assert_eq!(segment(&shown, id)["new_width_nm"], 700_000, "{shown}");
                assert_eq!(segment(&shown, id)["stop"]["reason"], "last_step", "{shown}");
            }
            assert_eq!(segment(&shown, blocked)["stop"], json!({"reason":"zone_connectivity","blocker":zone}), "{shown}");
            if !largest_fit {
                assert_eq!(shown["changes"].as_object().unwrap().len(), cycle.len(), "{shown}");
            }
            assert_eq!((s.revision(), s.undo.len()), history);
            assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
            assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
            assert!(cycle.iter().all(|&id| track(&s, id).width_nm == 700_000));
            assert!(connected(&s));
            assert_eq!(counts(&mut s, b), drc);
            assert_eq!(preview(&mut s, &params)["changes"], json!({}));
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(view(&s).tracks(), before);
        }
    }
}

/// The branch can shrink only when the compensated growth comes back. Its endpoint is
/// 0.60 mm from the trunk: the contact spans 0.70 mm before and after, but just 0.45 mm
/// while the growth is held by a prefix check that omitted the compensating shrink.
#[test]
fn retrace_exact_replans_dependent_shrink_after_zone_recovery() {
    use crate::board::geometry::Contour;
    let (mut s, b, front, _, vias) = zone_bridge_fixture(700_000);
    let zone = view(&s).zones()[0].id;
    let branch = add(&mut s, b, front, 1_200_000, &[(7_000_000, 36_000_000), (9_400_000, 36_000_000)])[0];
    let grow = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
    let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
    let blocked = add(&mut s, b, front, 200_000, &[(15_000_000, 35_000_000), (15_000_000, 39_950_000)])[0];
    add(&mut s, b, front, 1_400_000, &[(15_000_000, 45_000_000), (15_000_000, 41_250_000)]);
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    let contact = |s: &Session| copper(track(s, branch)).touches(&copper(track(s, grow)));
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(contact(&s) && joined(&s));
    assert!(!contact(&with_width(&s, branch, 700_000)));
    let before = view(&s).tracks().to_vec();
    let drc = counts(&mut s, b);
    for ids in [[branch, grow, shrink, blocked], [blocked, shrink, grow, branch]] {
        let params = json!({"board":b,"tracks":ids,"match_preferred":true});
        let history = (s.revision(), s.undo.len());
        let shown = preview(&mut s, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 3, "{shown}");
        for id in [branch, grow, shrink] {
            assert_eq!(segment(&shown, id)["new_width_nm"], 700_000, "{shown}");
            assert_eq!(segment(&shown, id)["stop"]["reason"], "last_step", "{shown}");
        }
        assert_eq!(segment(&shown, blocked)["stop"], json!({"reason":"zone_connectivity","blocker":zone}), "{shown}");
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([branch, grow, shrink, blocked].map(|id| track(&s, id).width_nm), [700_000, 700_000, 700_000, 200_000]);
        assert!(contact(&s) && joined(&s));
        assert_eq!(counts(&mut s, b), drc);
        assert_eq!(preview(&mut s, &params)["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
        assert!(contact(&s) && joined(&s));
    }
}

/// An exact local rival that would independently sever a zone bridge must be settled as
/// zone-blocked rather than blocking its otherwise legal neighbour via joint clearance.
#[test]
fn retrace_exact_keeps_legal_neighbour_beside_zone_blocked_rival() {
    for reverse in [false, true] {
        let (mut s, b, front, _back, vias) = zone_bridge_fixture(800_000);
        let zone = view(&s).zones()[0].id;
        let a = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 40_500_000)])[0];
        let b_id = add(&mut s, b, front, 200_000, &[(10_750_000, 35_000_000), (10_750_000, 37_000_000)])[0];
        let joined = |s: &Session| {
            let fill = crate::board::fill::compute(view(s)).unwrap();
            fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
        };
        assert!(joined(&s));
        let before_drc = s.execute(crate::CHECK_DESIGN, &json!({"board": b})).unwrap()["design_check"]["counts"].clone();
        let history = (s.revision(), s.undo.len());
        let order = if reverse { [b_id, a] } else { [a, b_id] };
        let params = json!({"board": b, "tracks": order});

        let shown = preview(&mut s, &params);
        assert_eq!(shown["changed"], true, "order {reverse}: {shown}");
        assert_eq!(segment(&shown, b_id)["new_width_nm"], 800_000, "{shown}");
        assert_eq!(segment(&shown, a)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, a)["stop"], json!({"reason": "zone_connectivity", "blocker": zone}), "{shown}");
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "{shown}");

        let applied = apply(&mut s, &params, &shown["changes"]).unwrap();
        assert_eq!(applied, shown);
        assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
        assert_eq!([a, b_id].map(|id| track(&s, id).width_nm), [200_000, 800_000]);
        assert!(joined(&s));
        assert_eq!(s.execute(crate::CHECK_DESIGN, &json!({"board": b})).unwrap()["design_check"]["counts"], before_drc);

        let repeat = preview(&mut s, &params);
        assert_eq!(repeat["changed"], false, "{repeat}");
        assert_eq!(repeat["changes"], json!({}));

        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!([a, b_id].map(|id| track(&s, id).width_nm), [200_000, 200_000]);
        assert!(joined(&s));
    }
}

/// A foreign track that cuts a narrow zone neck keeps its width when narrowing it would join two
/// previously separate same-net vias, with or without partial fits and through the browser
/// worker. Once an alternate path already connects those vias, narrowing succeeds in one Undo step.
#[test]
fn retrace_keeps_a_width_whose_narrowing_joins_separate_zone_islands() {
    let (mut s, b, front, back, vias) = zone_bridge_fixture(200_000);
    let zone = view(&s).zones()[0].id;
    let ids = add(&mut s, b, front, 800_000, &[(10_000_000, 35_000_000), (10_000_000, 40_500_000)]);
    let joined = |project: &crate::Project| {
        let fill = crate::board::fill::compute(project.board_view(project.board_target().unwrap()).unwrap()).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };

    let before = s.snapshot().unwrap();
    assert!(!joined(&before), "vias must start in separate filled-zone islands");
    let mut narrowed = (*before).clone();
    let pos = narrowed.board.tracks.binary_search_by_key(&ids[0], |t| t.id).unwrap();
    Arc::make_mut(&mut narrowed.board).tracks[pos].width_nm = 200_000;
    assert!(joined(&narrowed), "narrowing to 0.2 mm must join the two vias through the zone neck");

    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":ids,"match_preferred":true,"largest_fit":largest_fit});
        let shown = preview(&mut s, &params);
        assert_eq!(shown["changed"], false, "{shown}");
        assert_eq!(segment(&shown, ids[0])["requested_width_nm"], 200_000);
        assert_eq!(segment(&shown, ids[0])["new_width_nm"], 800_000);
        assert_eq!(segment(&shown, ids[0])["stop"], json!({"reason":"zone_connectivity","blocker":zone}), "{shown}");
        let (worker, fills) = browser_preview(&mut s, &params);
        assert_eq!(worker, shown);
        assert!(fills >= 2, "expected before/after worker fills, got {fills}");
        assert_not_reviewable(&mut s, &params, ids[0], [800_000, 200_000]);
    }

    // Once an alternate back-copper path already connects the two vias, narrowing preserves connectivity.
    add(&mut s, b, back, 200_000, &[(0, 40_000_000), (20_000_000, 40_000_000)]);
    assert!(joined(&s.snapshot().unwrap()));
    let rev_before = s.revision();
    let undo_before = s.undo.len();
    let preview = json!({"board": b, "tracks": ids, "match_preferred": true, "dry_run": true, "expected_revision": rev_before});
    let shown = s.execute(RETRACE_TRACKS, &preview).unwrap()["retrace_tracks"].clone();
    assert_eq!(shown["changed"], true, "{shown}");
    assert_eq!(shown["segments"][0]["new_width_nm"], 200_000, "{shown}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before, undo_before));

    let apply =
        json!({"board": b, "tracks": ids, "match_preferred": true, "dry_run": false, "reviewed": shown["changes"], "expected_revision": rev_before});
    let applied = s.execute(RETRACE_TRACKS, &apply).unwrap()["retrace_tracks"].clone();
    assert_eq!(applied, shown);
    assert_eq!((s.revision(), s.undo.len()), (rev_before + 1, undo_before + 1));
    assert_eq!(track(&s, ids[0]).width_nm, 200_000);
    assert!(joined(&s.snapshot().unwrap()));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(track(&s, ids[0]).width_nm, 800_000);
    assert!(joined(&s.snapshot().unwrap()));
}

/// Pads and vias are compared as groups, whatever number an island has on either board, and
/// every pair that is parted is named.
#[test]
fn parted_names_pads_and_vias_that_only_one_board_joins() {
    use super::{
        Copper,
        design_gate::{Parted, parted},
    };
    let [via_a, via_b] = [1, 2].map(Uuid::from_u128);
    let copper = |[pad_a, pad_b, a, b]: [usize; 4]| Copper {
        pads: [("1", pad_a), ("2", pad_b)].map(|(number, island)| (("U1".to_string(), number.to_string()), island)).into(),
        vias: [(via_a, a), (via_b, b)].into(),
        ..Copper::default()
    };
    let pair = |first: &str, second: String, island| Parted { pair: [first.to_string(), second], island };
    let base = copper([0, 1, 0, 1]);

    let renumbered = copper([7, 3, 7, 3]);
    assert_eq!(parted(&base, &renumbered), []);
    assert_eq!(parted(&renumbered, &base), []);

    let split = copper([0, 1, 2, 1]);
    assert_eq!(parted(&base, &split), [pair("U1:1", via_a.to_string(), 0)]);
    assert_eq!(parted(&split, &base), []);

    let joined = copper([5, 5, 5, 5]);
    assert_eq!(parted(&base, &joined), []);
    assert_eq!(parted(&joined, &base), [pair("U1:1", "U1:2".into(), 5), pair("U1:1", via_b.to_string(), 5)]);

    // Both vias change sides: each board joins pairs the other keeps apart.
    let crossed = copper([0, 1, 1, 0]);
    assert_eq!(parted(&base, &crossed).len(), 2);
    assert_eq!(parted(&crossed, &base).len(), 2);
}

/// Pour the three-pad net around its pads with thermal reliefs and block the north spoke of the
/// first two. The neighbouring pad already blocks one, so each keeps exactly the two it needs:
/// the outward one and the south one. Returns the names and centers of these two pads.
fn thermal_pads(s: &mut Session, front: Uuid) -> [(String, Point); 2] {
    let (_, pads, target) = crate::board::power::tests::command::drop_command::net_pads(s);
    let outline = [(-3, -4), (25, -4), (25, 8), (-3, 8)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    let options = Options { connection: Connection::Thermal, clearance_nm: Some(200_000), ..Options::new_zone() };
    s.apply(ADD_ZONE, &json!({"layer":front,"target":target,"points":outline,"options":options,"expected_revision":s.revision()})).unwrap();
    let board = view(s).target.board;
    [0, 1].map(|index| {
        let (_, pad, at) = &pads[index];
        beside(s, board, front, 500_000, *at, 500_000);
        (format!("{}:{}", pad["footprint"].as_str().unwrap(), pad["pad"].as_str().unwrap()), *at)
    })
}

/// A 1 mm long horizontal track centered `gap_nm` beyond the north edge of the 0.6 mm pad at
/// `pad`, or beyond the south edge when negative.
fn beside(s: &mut Session, board: Uuid, layer: Uuid, width: i64, pad: Point, gap_nm: i64) -> Uuid {
    let y = pad.y_nm + gap_nm + gap_nm.signum() * 300_000;
    add(s, board, layer, width, &[(pad.x_nm - 500_000, y), (pad.x_nm + 500_000, y)])[0]
}

/// One selection with a track limited by a zone neck, one by a thermal relief and a free one:
/// each limit is reported with its object, the free track takes the full width, and partial fits
/// end at the largest width without the finding.
#[test]
fn retrace_reports_zone_neck_and_thermal_limits_and_continues_with_the_others() {
    let (mut s, b, front, _, vias) = zone_bridge_fixture(800_000);
    let strip = view(&s).zones()[0].id;
    let neck = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 40_500_000)])[0];
    let [(pad, at), _] = thermal_pads(&mut s, front);
    // Above 0.6 mm its 0.2 mm clearance reaches the 0.3 mm thermal gap and takes the spoke.
    let thermal = beside(&mut s, b, front, 200_000, at, -800_000);
    let free = add(&mut s, b, front, 200_000, &[(60_000_000, 60_000_000), (70_000_000, 60_000_000)])[0];
    let finding = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        let spokes = fill.problems.iter().any(|problem| problem.items.contains(&pad));
        (fill.copper.vias[&vias[0]] != fill.copper.vias[&vias[1]], spokes)
    };
    assert_eq!(finding(&s), (false, false));

    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":[neck, thermal, free],"largest_fit":largest_fit});
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(segment(&shown, neck)["stop"], json!({"reason":"zone_connectivity","blocker":strip}), "{shown}");
        assert_eq!(segment(&shown, thermal)["stop"], json!({"reason":"thermal_spokes","blocker":pad}), "{shown}");
        assert_eq!(segment(&shown, free)["new_width_nm"], 800_000, "{shown}");
        for (id, cause) in [(neck, (true, false)), (thermal, (false, true))] {
            assert_eq!(segment(&shown, id)["requested_width_nm"], 800_000);
            let width = segment(&shown, id)["new_width_nm"].as_i64().unwrap();
            if largest_fit {
                assert!((200_001..800_000).contains(&width), "{shown}");
                assert_eq!(finding(&with_width(&s, id, width)), (false, false), "{width}");
                assert_eq!(finding(&with_width(&s, id, width + 1)), cause, "{width}");
            } else {
                assert_eq!(width, 200_000, "{shown}");
            }
        }
    }
}

/// Narrowing a track gives one pad its spoke back while widening another track would take one
/// from the next pad. The number of findings would stay the same, but the second is still new:
/// the widening is held and names its pad.
#[test]
fn retrace_reports_a_thermal_finding_that_would_replace_another() {
    let (mut s, b, front, ..) = zone_bridge_fixture(400_000);
    let [(starved, a), (pad, at)] = thermal_pads(&mut s, front);
    let wide = beside(&mut s, b, front, 800_000, a, -900_000);
    let near = beside(&mut s, b, front, 200_000, at, -800_000);
    let short_of_spokes = |s: &Session| -> Vec<String> {
        crate::board::fill::compute(view(s)).unwrap().problems.iter().flat_map(|problem| problem.items.clone()).collect()
    };
    assert_eq!(short_of_spokes(&s), [starved]);
    assert_eq!(short_of_spokes(&with_width(&s, near, 400_000)).len(), 2);

    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":[wide, near],"match_preferred":true,"largest_fit":largest_fit});
        let shown = preview(&mut s, &params);
        assert_eq!(segment(&shown, wide)["new_width_nm"], 400_000, "{shown}");
        assert_eq!(segment(&shown, near)["stop"], json!({"reason":"thermal_spokes","blocker":pad}), "{shown}");
        let width = segment(&shown, near)["new_width_nm"].as_i64().unwrap();
        assert_eq!(width > 200_000, largest_fit, "{shown}");
        assert!(width < 400_000, "{shown}");
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!(short_of_spokes(&s), Vec::<String>::new());
        assert_eq!(preview(&mut s, &params)["changed"], false);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!((track(&s, wide).width_nm, track(&s, near).width_nm), (800_000, 200_000));
    }
}

/// Two adjacent pads on different nets, with openings reaching 0.15 mm beyond the pad edges.
fn mask_opening() -> (Session, Uuid, Point, Point, String) {
    let mut s = super::tests::routed_fixture();
    let b = view(&s).target.board;
    let mut project = s.snapshot().unwrap();
    for definition in Arc::make_mut(&mut Arc::make_mut(&mut project).board).definitions.values_mut() {
        Arc::make_mut(definition).process = Some(Process { mask_margin_nm: Some(150_000), ..Process::default() });
    }
    s.open_snapshot(project);
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 100_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":rules})).unwrap();
    let (own, foreign, blocker) = {
        let footprint = view(&s).footprints().min_by_key(|footprint| footprint.pads[0].center.x_nm).unwrap();
        let mut pads: Vec<_> = footprint.pads.iter().map(|pad| (pad.center, pad.number.clone())).collect();
        pads.sort_by_key(|(at, _)| at.x_nm);
        (pads[0].0, pads[1].0, format!("{}:{}", footprint.id, pads[1].1))
    };
    (s, b, own, foreign, blocker)
}

/// From one pad past the other, above or below it. Return the horizontal leg.
fn past_pad(s: &mut Session, own: Point, foreign: Point, offset: i64, width: i64) -> Uuid {
    let y = foreign.y_nm + offset;
    let board = view(s).target.board;
    let layer = super::tests::copper_layers(s)[0];
    let ids = add(s, board, layer, width, &[(own.x_nm, own.y_nm), (own.x_nm, y), (foreign.x_nm + 1_500_000, y)]);
    ids.into_iter().find(|&id| track(s, id).start.y_nm == track(s, id).end.y_nm).unwrap()
}

/// A bridge would move from one side of the very same opening to the other. Neither the net
/// pair, the pad nor the number of findings changes; the newly exposed track still matters.
#[test]
fn retrace_does_not_trade_exposed_tracks_at_one_mask_opening() {
    let (mut s, b, own, foreign, blocker) = mask_opening();
    let near = past_pad(&mut s, own, foreign, -570_000, 200_000);
    let wide = past_pad(&mut s, own, foreign, 620_000, 400_000);
    let bridges = |s: &mut Session| counts(s, b)["solder_mask_bridge"].as_u64().unwrap_or(0);
    let before = bridges(&mut s);
    assert!(before > 0);
    let mut swapped = with_width(&with_width(&s, wide, 300_000), near, 300_000);
    assert_eq!(bridges(&mut swapped), before);
    let params = json!({"board":b,"tracks":[near,wide],"match_preferred":true});
    let shown = preview(&mut s, &params);
    assert_eq!(segment(&shown, near)["stop"], json!({"reason":"solder_mask_bridge","blocker":blocker}), "{shown}");
    assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
    assert_eq!([near, wide].map(|id| track(&s, id).width_nm), [200_000, 300_000]);
    assert_eq!(bridges(&mut s), before - 1);
}

/// Partial fits end where the copper would enter the opening, and exact ones keep the width.
#[test]
fn retrace_takes_the_largest_width_outside_a_foreign_mask_opening() {
    let (mut s, b, own, foreign, blocker) = mask_opening();
    // 0.27 mm from the pad edge, so 0.12 mm from its opening.
    let near = past_pad(&mut s, own, foreign, -570_000, 200_000);
    let bridges = |s: &mut Session| counts(s, b)["solder_mask_bridge"].as_u64().unwrap_or(0);
    let start = bridges(&mut s);
    assert_eq!(bridges(&mut with_width(&s, near, 300_000)), start + 1);

    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":[near],"largest_fit":largest_fit});
        let shown = if largest_fit { apply_and_undo(&mut s, b, &params) } else { preview(&mut s, &params) };
        assert_eq!(segment(&shown, near)["stop"], json!({"reason":"solder_mask_bridge","blocker":blocker}), "{shown}");
        let width = segment(&shown, near)["new_width_nm"].as_i64().unwrap();
        if largest_fit {
            assert!((235_000..=240_000).contains(&width), "{shown}");
            assert_eq!(bridges(&mut with_width(&s, near, width + 1)), start + 1);
        } else {
            assert_eq!(width, 200_000, "{shown}");
        }
    }
}

/// Two free 0.20 mm tracks beside a track-restricting footprint rule area: in exact mode, the
/// neighbour blocked by the area cannot grow, leaving room for the other to reach 0.30 mm.
/// Without the area both targets are individually feasible and compete symmetrically.
#[test]
fn retrace_exact_keeps_legal_growth_beside_rule_area_blocked_neighbour() {
    for first_lower in [true, false] {
        let mut s = super::tests::routed_fixture();
        let b = view(&s).target.board;
        let l = super::tests::copper_layers(&s)[0];
        let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":rules})).unwrap();
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let [a, b_id] = if first_lower { [1, 2] } else { [2, 1] }.map(Uuid::from_u128);
        for (id, y_nm) in [(a, 10_000_000), (b_id, 10_385_000)] {
            board.tracks.push(Track {
                id,
                layer: l,
                width_nm: 200_000,
                start: Point { x_nm: 0, y_nm },
                end: Point { x_nm: 6_000_000, y_nm },
                locked: false,
            });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        // Without the rule area both 0.30 mm targets are feasible alone but leave 0.085 mm
        // together, so default exact widening leaves both tracks alone in either UUID order.
        let params = json!({"board":b,"tracks":[a, b_id]});
        let competing = preview(&mut s, &params);
        assert_eq!(competing["changed"], false, "order {first_lower}: {competing}");
        for id in [a, b_id] {
            assert_eq!(segment(&competing, id)["new_width_nm"], 200_000, "{competing}");
            assert_eq!(segment(&competing, id)["stop"]["reason"], "clearance", "{competing}");
            assert_eq!(segment(&competing, id)["steps_taken_nm"], json!([]));
        }

        // Adding the Width Limit area makes `b_id` independently impossible; restoring it leaves
        // 0.135 mm clearance so `a` reaches 0.30 mm cleanly.
        restrict_tracks(&mut s, 10_505_000);
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "order {first_lower}: {shown}");
        assert_eq!(shown["changes"][a.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, a)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, a)["steps_taken_nm"], json!([]));
        assert_eq!(segment(&shown, b_id)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["stop"]["reason"], "rule_area", "{shown}");
        assert!(segment(&shown, b_id)["stop"]["blocker"].as_str().unwrap().contains("Width Limit"), "{shown}");
    }
}

/// With the hard minimum raised to 0.26 mm after drawing two 0.20 mm tracks, `b_id`'s minimum
/// intrinsically hits the rule area while `a`'s only collided with `b_id`'s provisional minimum.
/// Restoring `b_id` lets `a` reach 0.30 mm under `largest_fit` and clears `a`'s width violation.
#[test]
fn retrace_largest_fit_keeps_legal_growth_when_neighbour_minimum_is_blocked() {
    for first_lower in [true, false] {
        let mut s = super::tests::routed_fixture();
        let b = view(&s).target.board;
        let l = super::tests::copper_layers(&s)[0];
        let initial = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":initial})).unwrap();
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let [a, b_id] = if first_lower { [1, 2] } else { [2, 1] }.map(Uuid::from_u128);
        for (id, y_nm) in [(a, 10_000_000), (b_id, 10_385_000)] {
            board.tracks.push(Track {
                id,
                layer: l,
                width_nm: 200_000,
                start: Point { x_nm: 0, y_nm },
                end: Point { x_nm: 6_000_000, y_nm },
                locked: false,
            });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));
        restrict_tracks(&mut s, 10_505_000);
        let stricter = RuleValues { min_track_width_nm: 260_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":stricter})).unwrap();

        let before = view(&s).tracks().to_vec();
        let mut expected_counts = counts(&mut s, b);
        let width_errors = expected_counts["track_width"].as_u64().unwrap();
        assert!(width_errors >= 2, "{expected_counts}");
        expected_counts["track_width"] = json!(width_errors - 1);

        let params = json!({"board":b,"tracks":[a, b_id],"largest_fit":true});
        let shown = preview(&mut s, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "order {first_lower}: {shown}");
        assert_eq!(shown["changes"][a.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, a)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["stop"]["reason"], "rule_area", "{shown}");
        assert!(segment(&shown, b_id)["stop"]["blocker"].as_str().unwrap().contains("Width Limit"), "{shown}");
        assert_eq!(shown["narrowed"].as_array().unwrap().len(), 1, "{shown}");
        assert_eq!(shown["narrowed"][0]["track"], json!(b_id));
        assert_eq!(shown["narrowed"][0]["retrace_width_nm"], 200_000);

        let undo = s.undo.len();
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!(s.undo.len(), undo + 1);
        assert_eq!([a, b_id].map(|id| track(&s, id).width_nm), [300_000, 200_000]);
        assert_eq!(counts(&mut s, b), expected_counts);
        assert_eq!(preview(&mut s, &params)["changed"], false);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
    }
}

/// Two selected 0.60 mm tracks touching at a junction where the trunk also touches an unselected
/// 0.30 mm branch that forces the trunk to stay at 0.60 mm. Restoring the trunk lets the selected
/// branch shrink to 0.30 mm and keep both junctions under both exact and partial Match modes.
#[test]
fn retrace_match_keeps_branch_shrink_when_trunk_holds_for_fixed_neighbour() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3], [3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [branch_b, trunk_c, fixed_d] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (fixed_d, 300_000, Point { x_nm: 3_000_000, y_nm: -350_000 }, Point { x_nm: 3_000_000, y_nm: -2_000_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, fixed_d));
        let before = view(&s).tracks().to_vec();
        let findings = counts(&mut s, b);

        for largest_fit in [false, true] {
            let params = json!({"board":b,"tracks":[branch_b, trunk_c],"match_preferred":true,"largest_fit":largest_fit});
            let shown = preview(&mut s, &params);
            assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "ids={ids:?} largest_fit={largest_fit}: {shown}");
            assert_eq!(shown["changes"][branch_b.to_string()]["new_width_nm"], 300_000, "{shown}");
            assert_eq!(segment(&shown, branch_b)["new_width_nm"], 300_000, "{shown}");
            assert_eq!(segment(&shown, branch_b)["narrowed"], true, "{shown}");
            assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 600_000, "{shown}");
            assert_eq!(segment(&shown, trunk_c)["stop"], json!({"reason":"attachment","blocker":fixed_d}), "{shown}");

            let undo = s.undo.len();
            assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
            assert_eq!(s.undo.len(), undo + 1);
            assert_eq!([branch_b, trunk_c, fixed_d].map(|id| track(&s, id).width_nm), [300_000, 600_000, 300_000]);
            assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, fixed_d));
            assert_eq!(counts(&mut s, b), findings);
            let repeat = preview(&mut s, &params);
            assert_eq!(repeat["changed"], false);
            assert_eq!(repeat["changes"], json!({}));
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(view(&s).tracks(), before);
        }
    }
}

/// Settling a mandatory shrink attachment hold before judging growth conflicts lets an
/// unobstructed neighbour reach 0.30 mm in exact Match and under raised-minimum `largest_fit`,
/// while keeping the symmetric rejection when both competing growths are truly feasible.
#[test]
fn retrace_match_settles_mandatory_attachment_before_growth_conflicts() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3, 4], [4, 3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [a, b_id, c, d] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, y_nm) in [(a, 200_000, 0), (b_id, 200_000, 385_000), (c, 600_000, 935_000)] {
            board.tracks.push(Track { id, layer: l, width_nm, start: Point { x_nm: 0, y_nm }, end: Point { x_nm: 5_000_000, y_nm }, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        // Without branch D, C shrinks to 0.30 mm and A and B are both feasible alone, so exact
        // Match rejects the two competing growths symmetrically.
        let exact_params = json!({"board":b,"tracks":[a, b_id, c],"match_preferred":true,"largest_fit":false});
        let symmetric = preview(&mut s, &exact_params);
        assert_eq!(symmetric["changes"].as_object().unwrap().len(), 1, "ids={ids:?}: {symmetric}");
        assert_eq!(symmetric["changes"][c.to_string()]["new_width_nm"], 300_000, "{symmetric}");
        for id in [a, b_id] {
            assert_eq!(segment(&symmetric, id)["new_width_nm"], 200_000, "{symmetric}");
            assert_eq!(segment(&symmetric, id)["stop"]["reason"], "clearance", "{symmetric}");
        }

        // Add unselected 0.30 mm branch D touching C: C must stay 0.60 mm, which blocks B at
        // 0.30 mm (exact) and 0.26 mm (raised minimum) and leaves room for A to reach 0.30 mm.
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        board.tracks.push(Track {
            id: d,
            layer: l,
            width_nm: 300_000,
            start: Point { x_nm: 2_000_000, y_nm: 1_285_000 },
            end: Point { x_nm: 2_000_000, y_nm: 3_000_000 },
            locked: false,
        });
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));
        assert!(copper(track(&s, c)).touches(&copper(track(&s, d))));

        // Variant 1: exact Match (`largest_fit: false`).
        let before = view(&s).tracks().to_vec();
        let findings = counts(&mut s, b);
        let shown = preview(&mut s, &exact_params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][a.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, a)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["stop"], json!({"reason":"clearance","blocker":c}), "{shown}");
        assert_eq!(segment(&shown, c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, c)["stop"], json!({"reason":"attachment","blocker":d}), "{shown}");
        let undo = s.undo.len();
        assert_eq!(apply(&mut s, &exact_params, &shown["changes"]).unwrap(), shown);
        assert_eq!(s.undo.len(), undo + 1);
        assert_eq!([a, b_id, c, d].map(|id| track(&s, id).width_nm), [300_000, 200_000, 600_000, 300_000]);
        assert!(copper(track(&s, c)).touches(&copper(track(&s, d))));
        assert_eq!(counts(&mut s, b), findings);
        assert_eq!(preview(&mut s, &exact_params)["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);

        // Variant 2: `largest_fit: true` with hard minimum raised to 0.26 mm after drawing.
        let stricter = RuleValues { min_track_width_nm: 260_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":stricter})).unwrap();
        let before = view(&s).tracks().to_vec();
        let mut expected_counts = counts(&mut s, b);
        let width_errors = expected_counts["track_width"].as_u64().unwrap();
        assert!(width_errors >= 2, "{expected_counts}");
        expected_counts["track_width"] = json!(width_errors - 1);

        let partial_params = json!({"board":b,"tracks":[a, b_id, c],"match_preferred":true,"largest_fit":true});
        let shown = preview(&mut s, &partial_params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][a.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, a)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, b_id)["stop"], json!({"reason":"clearance","blocker":c}), "{shown}");
        assert_eq!(segment(&shown, c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, c)["stop"], json!({"reason":"attachment","blocker":d}), "{shown}");
        let undo = s.undo.len();
        assert_eq!(apply(&mut s, &partial_params, &shown["changes"]).unwrap(), shown);
        assert_eq!(s.undo.len(), undo + 1);
        assert_eq!([a, b_id, c, d].map(|id| track(&s, id).width_nm), [300_000, 200_000, 600_000, 300_000]);
        assert!(copper(track(&s, c)).touches(&copper(track(&s, d))));
        assert_eq!(counts(&mut s, b), expected_counts);
        assert_eq!(preview(&mut s, &partial_params)["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
    }
}

/// In exact Match, eliminating independently impossible solo growth (`branch_d` blocked by
/// unselected `blocker_e`) before finalizing mutual shrink-vs-shrink losses reveals that
/// `trunk_c` must stay at 0.60 mm to keep `branch_d`, allowing `branch_b` to shrink to 0.30 mm.
#[test]
fn retrace_exact_match_eliminates_impossible_growth_before_mutual_shrink_loss() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3, 4], [4, 3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [branch_b, trunk_c, branch_d, blocker_e] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (branch_d, 200_000, Point { x_nm: 3_000_000, y_nm: -275_000 }, Point { x_nm: 3_000_000, y_nm: -2_000_000 }),
            (blocker_e, 200_000, Point { x_nm: 3_350_000, y_nm: -1_000_000 }, Point { x_nm: 3_350_000, y_nm: -2_000_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d));
        let before = view(&s).tracks().to_vec();
        let findings = counts(&mut s, b);

        let params = json!({"board":b,"tracks":[branch_b, trunk_c, branch_d],"match_preferred":true,"largest_fit":false});
        let shown = preview(&mut s, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][branch_b.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["stop"], json!({"reason":"attachment","blocker":branch_d}), "{shown}");
        assert_eq!(segment(&shown, branch_d)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, branch_d)["stop"], json!({"reason":"clearance","blocker":blocker_e}), "{shown}");

        let undo = s.undo.len();
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!(s.undo.len(), undo + 1);
        assert_eq!([branch_b, trunk_c, branch_d, blocker_e].map(|id| track(&s, id).width_nm), [300_000, 600_000, 200_000, 200_000]);
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d));
        assert_eq!(counts(&mut s, b), findings);
        let repeat = preview(&mut s, &params);
        assert_eq!(repeat["changed"], false, "{repeat}");
        assert_eq!(repeat["changes"], json!({}));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks(), before);
    }
}

/// Under `largest_fit`, a trunk held only because shared growth initially left its branch too
/// narrow is released once the settled branch reaches a supporting width, keeping that branch
/// width, redistributing remaining room and converging in one apply with no changes on repeat.
#[test]
fn retrace_largest_fit_releases_provisional_attachment_hold_and_is_idempotent() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3], [3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [trunk_c, branch_d, neighbour_e] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_d, 200_000, Point { x_nm: 2_000_000, y_nm: 285_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (neighbour_e, 200_000, Point { x_nm: 2_385_000, y_nm: 532_000 }, Point { x_nm: 2_385_000, y_nm: 2_000_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_d));
        let params = json!({"board":b,"tracks":[trunk_c, branch_d, neighbour_e],"match_preferred":true,"largest_fit":true});
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 3, "ids={ids:?}: {shown}");
        assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["stop"], json!({"reason":"last_step"}), "{shown}");
        assert_eq!(segment(&shown, branch_d)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_d)["stop"], json!({"reason":"last_step"}), "{shown}");
        assert_eq!(segment(&shown, neighbour_e)["new_width_nm"], 210_000, "{shown}");
        assert_eq!(segment(&shown, neighbour_e)["stop"], json!({"reason":"clearance","blocker":branch_d}), "{shown}");
        assert_eq!(
            shown["narrowed"],
            json!([{"track":neighbour_e,"preferred_nm":300_000,"retrace_width_nm":210_000,"stop":{"reason":"clearance","blocker":branch_d}}]),
            "{shown}"
        );

        let fresh = preview(&mut s, &params);
        let applied = apply(&mut s, &params, &fresh["changes"]).unwrap();
        assert_eq!(applied, fresh);
        assert_eq!([trunk_c, branch_d, neighbour_e].map(|id| track(&s, id).width_nm), [300_000, 300_000, 210_000]);
        assert!(touches(&s, trunk_c, branch_d));
        s.apply("edit.undo", &json!({})).unwrap();
    }
}

/// In exact Match, a growth initially blocked only by a temporarily `MutualHeld` shrink reopens
/// once that shrink settles at its smaller width, while the trunk stays wide to keep its
/// attachment and refreshes its blocker against the final settled copper.
#[test]
fn retrace_exact_match_reopens_growth_after_mutual_shrink_settles() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3], [3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [branch_b, trunk_c, branch_d] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (branch_d, 200_000, Point { x_nm: 2_550_000, y_nm: 275_000 }, Point { x_nm: 2_550_000, y_nm: 2_000_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d) && !touches(&s, branch_b, branch_d));

        let params = json!({"board":b,"tracks":[branch_b, trunk_c, branch_d],"match_preferred":true,"largest_fit":false});
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 2, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][branch_b.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(shown["changes"][branch_d.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, branch_b)["stop"], json!({"reason":"last_step"}), "{shown}");
        assert_eq!(segment(&shown, branch_d)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_d)["narrowed"], false, "{shown}");
        assert_eq!(segment(&shown, branch_d)["stop"], json!({"reason":"last_step"}), "{shown}");
        assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["stop"], json!({"reason":"attachment","blocker":branch_b}), "{shown}");

        let fresh = preview(&mut s, &params);
        let applied = apply(&mut s, &params, &fresh["changes"]).unwrap();
        assert_eq!(applied, fresh);
        assert_eq!([branch_b, trunk_c, branch_d].map(|id| track(&s, id).width_nm), [300_000, 600_000, 300_000]);
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d) && !touches(&s, branch_b, branch_d));
        s.apply("edit.undo", &json!({})).unwrap();
    }
}

/// When a reopened exact growth competes with a neighbouring growth that was already active,
/// both are rejected symmetrically in either UUID order rather than favouring whichever grew
/// first before the shrink settled.
#[test]
fn retrace_exact_match_reopened_growth_competes_symmetrically() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3, 4], [4, 3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [branch_b, trunk_c, branch_d, rival_e] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (branch_d, 200_000, Point { x_nm: 2_550_000, y_nm: 275_000 }, Point { x_nm: 2_550_000, y_nm: 2_000_000 }),
            (rival_e, 200_000, Point { x_nm: 2_935_000, y_nm: 600_000 }, Point { x_nm: 2_935_000, y_nm: 2_000_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d));

        let params = json!({"board":b,"tracks":[branch_b, trunk_c, branch_d, rival_e],"match_preferred":true,"largest_fit":false});
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][branch_b.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["stop"]["reason"], "attachment", "{shown}");
        assert_eq!(segment(&shown, branch_d)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, branch_d)["stop"], json!({"reason":"clearance","blocker":rival_e}), "{shown}");
        assert_eq!(segment(&shown, rival_e)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, rival_e)["stop"], json!({"reason":"clearance","blocker":branch_d}), "{shown}");
    }
}

/// Deferring joint-only growth rejections while mutual and provisional holds are still unsettled
/// re-evaluates the entire conflict component (`branch_d`, `rival_e`, `rival_f`) together once
/// `branch_b` settles at 0.30 mm, keeping all three rivals symmetric with valid final blockers,
/// an empty repeat, unchanged DRC and one Undo step in both UUID orders.
#[test]
fn retrace_exact_match_defers_joint_rivals_across_provisional_reopen() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3, 4, 5], [5, 4, 3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [branch_b, trunk_c, branch_d, rival_e, rival_f] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (branch_d, 200_000, Point { x_nm: 2_550_000, y_nm: 275_000 }, Point { x_nm: 2_550_000, y_nm: 2_000_000 }),
            (rival_e, 200_000, Point { x_nm: 2_935_000, y_nm: 600_000 }, Point { x_nm: 2_935_000, y_nm: 2_000_000 }),
            (rival_f, 200_000, Point { x_nm: 3_320_000, y_nm: 600_000 }, Point { x_nm: 3_320_000, y_nm: 2_000_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d));

        let params = json!({"board":b,"tracks":[branch_b, trunk_c, branch_d, rival_e, rival_f],"match_preferred":true,"largest_fit":false});
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][branch_b.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["stop"]["reason"], "attachment", "{shown}");
        assert_eq!(segment(&shown, branch_d)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, branch_d)["stop"], json!({"reason":"clearance","blocker":rival_e}), "{shown}");
        assert_eq!(segment(&shown, rival_e)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, rival_e)["stop"]["reason"], "clearance", "{shown}");
        let e_blocker = segment(&shown, rival_e)["stop"]["blocker"].as_str().unwrap();
        assert!(e_blocker == branch_d.to_string() || e_blocker == rival_f.to_string(), "ids={ids:?}: {shown}");
        assert_eq!(segment(&shown, rival_f)["new_width_nm"], 200_000, "{shown}");
        assert_eq!(segment(&shown, rival_f)["stop"], json!({"reason":"clearance","blocker":rival_e}), "{shown}");
    }
}

/// D can grow once B shrinks. X then needs W to grow, W needs Z to shrink, Z needs Y to
/// grow, and Y needs X to shrink. None of those four changes fits by itself.
#[test]
fn retrace_exact_match_recovers_a_cycle_after_releasing_growth() {
    for ids in [[1, 2, 3, 4, 5, 6, 7], [7, 6, 5, 4, 3, 2, 1]] {
        let (mut s, board, layer) = fixture(300_000);
        let [b, c, d, x, w, y, z] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let copper = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (d, 200_000, Point { x_nm: 2_550_000, y_nm: 275_000 }, Point { x_nm: 2_550_000, y_nm: 2_500_000 }),
            (x, 600_000, Point { x_nm: 2_550_000, y_nm: 2_775_000 }, Point { x_nm: 6_500_000, y_nm: 2_775_000 }),
            (w, 200_000, Point { x_nm: 3_000_000, y_nm: 3_050_000 }, Point { x_nm: 4_000_000, y_nm: 3_050_000 }),
            (y, 200_000, Point { x_nm: 5_000_000, y_nm: 3_325_000 }, Point { x_nm: 6_000_000, y_nm: 3_325_000 }),
            (z, 600_000, Point { x_nm: 3_000_000, y_nm: 3_600_000 }, Point { x_nm: 6_500_000, y_nm: 3_600_000 }),
        ] {
            copper.tracks.push(Track { id, layer, width_nm, start, end, locked: false });
        }
        copper.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));
        let params = json!({"board":board,"tracks":[b,c,d,x,w,y,z],"match_preferred":true});
        let shown = apply_and_undo(&mut s, board, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 6, "ids={ids:?}: {shown}");
        for id in [b, d, x, w, y, z] {
            assert_eq!(shown["changes"][id.to_string()]["new_width_nm"], 300_000, "{shown}");
            assert_eq!(segment(&shown, id)["stop"], json!({"reason":"last_step"}), "{shown}");
        }
        assert_eq!(segment(&shown, c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, c)["stop"], json!({"reason":"attachment","blocker":b}), "{shown}");
    }
}

/// When a shrinking track depends on a provisionally held growth to keep its junction, the final
/// viability pass recovers that shrink in the same pass once the growth reopens and succeeds,
/// leaving an empty repeat, unchanged DRC and one Undo step in both UUID orders.
#[test]
fn retrace_exact_match_viability_recovers_shrink_after_provisional_growth_reopens() {
    use crate::board::geometry::Contour;
    let copper = |t: Track| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.);
    for ids in [[1, 2, 3, 4], [4, 3, 2, 1]] {
        let (mut s, b, l) = fixture(300_000);
        let [branch_b, trunk_c, branch_d, branch_x] = ids.map(Uuid::from_u128);
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        for (id, width_nm, start, end) in [
            (trunk_c, 600_000, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }),
            (branch_b, 600_000, Point { x_nm: 2_000_000, y_nm: 400_000 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }),
            (branch_d, 200_000, Point { x_nm: 2_550_000, y_nm: 275_000 }, Point { x_nm: 2_550_000, y_nm: 2_500_000 }),
            (branch_x, 600_000, Point { x_nm: 2_550_000, y_nm: 2_775_000 }, Point { x_nm: 4_500_000, y_nm: 2_775_000 }),
        ] {
            board.tracks.push(Track { id, layer: l, width_nm, start, end, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));

        let touches = |s: &Session, x, y| copper(track(s, x)).touches(&copper(track(s, y)));
        assert!(touches(&s, trunk_c, branch_b) && touches(&s, trunk_c, branch_d) && touches(&s, branch_d, branch_x));

        let params = json!({"board":b,"tracks":[branch_b, trunk_c, branch_d, branch_x],"match_preferred":true,"largest_fit":false});
        let shown = apply_and_undo(&mut s, b, &params);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 3, "ids={ids:?}: {shown}");
        assert_eq!(shown["changes"][branch_b.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(shown["changes"][branch_d.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(shown["changes"][branch_x.to_string()]["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_b)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, branch_d)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_x)["new_width_nm"], 300_000, "{shown}");
        assert_eq!(segment(&shown, branch_x)["narrowed"], true, "{shown}");
        assert_eq!(segment(&shown, branch_x)["stop"], json!({"reason":"last_step"}), "{shown}");
        assert_eq!(segment(&shown, trunk_c)["new_width_nm"], 600_000, "{shown}");
        assert_eq!(segment(&shown, trunk_c)["stop"], json!({"reason":"attachment","blocker":branch_b}), "{shown}");
    }
}

/// A header whose plated pads are open 0.3 mm beyond their copper on both faces, and a track from
/// its first pad that ends in the opening of the second without touching that pad's copper.
fn plated_mask_opening() -> (Session, Uuid) {
    let (mut s, board, front) = fixture(300_000);
    for x_nm in [0, 15_000_000] {
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for terminal in ["1", "2"] {
        let [from, to] = [0, 1].map(|index| json!({"symbol":symbols[index],"terminal":terminal}));
        s.apply(crate::CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":s.revision()})).unwrap();
    }
    let components: Vec<_> = s.project().unwrap().components().map(|component| component.id()).collect();
    for (component, x_nm) in components.iter().zip([0, 15_000_000]) {
        let assign = json!({"component":component,"library":"basic-components","definition":"header-1x02-254","definition_revision":3,
            "mapping":{"1":"1","2":"2"},"expected_revision":s.revision()});
        s.apply(crate::ASSIGN_FOOTPRINT, &assign).unwrap();
        s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let mut project = s.snapshot().unwrap();
    for definition in Arc::make_mut(&mut Arc::make_mut(&mut project).board).definitions.values_mut() {
        Arc::make_mut(definition).process = Some(Process { mask_margin_nm: Some(300_000), ..Process::default() });
    }
    s.open_snapshot(project);
    let [own, foreign] = ["1", "2"].map(|number| {
        let footprint = view(&s).footprints().min_by_key(|footprint| footprint.pads[0].center.x_nm).unwrap();
        footprint.pads.iter().find(|pad| pad.number == number).unwrap().center
    });
    let exposed = add(&mut s, board, front, 300_000, &[(own.x_nm, own.y_nm), (foreign.x_nm, foreign.y_nm + 1_300_000)])[0];
    (s, exposed)
}

/// The kinds of the findings that the design gate calls new when `s` becomes `next`.
fn gate_findings(s: &Session, next: &Arc<crate::Project>) -> Vec<Option<crate::board::drc::Kind>> {
    use std::{
        pin::pin,
        sync::atomic::AtomicBool,
        task::{Context, Poll, Waker},
    };
    let snapshot = s.snapshot().unwrap();
    let source = crate::board::work::Source {
        fill_authority: snapshot.fill_authority(),
        fill_slot_stamp: None,
        session: Arc::new(()),
        opening: 0,
        revision: s.revision(),
        target: view(s).target,
        effective: view(s).effective_rules(),
        snapshot,
    };
    let (canceled, host) = (AtomicBool::new(false), super::host_fill::HostFill::default());
    let mut gate = super::design_gate::DesignGate::new(&source, &canceled, &host, "Canceled.");
    let mut findings = pin!(gate.new_findings(next));
    loop {
        if let Poll::Ready(found) = findings.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return found.unwrap().into_iter().map(|finding| finding.kind).collect();
        }
    }
}

/// A plated pad is open on both faces under one name. A bridge that leaves its front opening does
/// not excuse a new one in the back opening, while a narrower track in the same opening is no news.
#[test]
fn a_mask_bridge_on_the_other_face_is_a_new_finding() {
    let (mut s, exposed) = plated_mask_opening();
    let board = view(&s).target.board;
    let back = super::tests::copper_layers(&s)[1];
    assert_eq!(counts(&mut s, board)["solder_mask_bridge"], 1);

    let narrower = with_width(&s, exposed, 200_000);
    assert_eq!(gate_findings(&s, &narrower.snapshot().unwrap()), []);

    let mut moved = s.snapshot().unwrap();
    let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut moved).board).tracks;
    tracks.iter_mut().find(|track| track.id == exposed).unwrap().layer = back;
    let mut other_face = Session::default();
    other_face.open_snapshot(moved.clone());
    assert_eq!(counts(&mut other_face, board)["solder_mask_bridge"], 1);
    assert_eq!(gate_findings(&s, &moved), [Some(crate::board::drc::Kind::SolderMaskBridge)]);
}
