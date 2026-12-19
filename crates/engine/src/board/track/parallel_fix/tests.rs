//! Tests for `pcb.propose_parallel_run_fix`: done test (40 mm at 0.15 mm against 20 mm limit),
//! multi-band gap selection, dry-run/apply/undo atomicity, free-side fallback, named refusals,
//! collinear chains, diagonal runs, and stepped copper-job parity.
use super::*;
use crate::board::{
    arc::SET_ARCS,
    assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
    definition::basic_components,
    rules::Values,
    track::tests::{copper_layers, view},
    update::INITIALIZE_BASELINE,
};
use crate::nets::{Anchor, AnchorKind, CREATE_PAIR, ClassTarget, PROMOTE, new_pair_id};
use crate::{ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_COPPER_LOCKED, SET_RULES};

const MM: i64 = 1_000_000;
const WIDTH: i64 = 250_000;

fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

fn propose(s: &mut Session, mut params: Value) -> Result<Value, CommandError> {
    if params.get("expected_revision").is_none() {
        params["expected_revision"] = json!(s.revision());
    }
    s.execute(PROPOSE_PARALLEL_RUN_FIX, &params)
}

/// Four placed 0402 resistors forming two independent nets (rows at y = 5 mm and y = 25 mm),
/// with optional extra resistor pairs for blocking nets.
fn fixture_with_pairs(copper_count: usize, pairs: &[(i64, i64)]) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let count = pairs.len() * 2;
    for index in 0..count {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":index as i64 * 10 * MM,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    for (pair_idx, &(x_right, y)) in pairs.iter().enumerate() {
        for (side, x) in [(0, 5), (1, x_right)] {
            let (_, component) = symbols[pair_idx * 2 + side];
            let component = format!("component-{component}");
            apply(
                &mut s,
                ASSIGN_FOOTPRINT,
                json!({"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
            );
            apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x * MM,"y_nm":y * MM}));
        }
        let terminal = |index: usize, number: &str| json!({"symbol":symbols[index].0,"terminal":number});
        apply(&mut s, CONNECT_PINS, json!({"from":terminal(pair_idx * 2, "2"),"to":terminal(pair_idx * 2 + 1, "1")}));
    }
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":copper_count,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    s
}

fn fixture(copper_count: usize) -> Session {
    fixture_with_pairs(copper_count, &[(55, 5), (55, 25)])
}

/// Derived `ClassTarget` for the net attached to pad 2 of the left resistor of pair `pair_idx`.
fn net_target(s: &Session, pair_idx: usize) -> ClassTarget {
    let project = s.project().unwrap();
    let object = *project.components.keys().nth(pair_idx * 2).unwrap();
    ClassTarget::Derived {
        anchor: Anchor {
            kind: AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object,
            terminal: "2".into(),
        },
    }
}

/// Pad 2 of the left resistor at (5, `y`) mm.
fn left_pad(s: &Session, y_mm: i64) -> Point {
    let footprint = view(s).footprints().find(|f| f.position == Point { x_nm: 5 * MM, y_nm: y_mm * MM }).unwrap();
    footprint.pads.iter().find(|pad| pad.number == "2").unwrap().center
}

/// Route on front copper from left pad at `row_mm` through (`entry_x_nm`, `row_mm`) and `points`.
fn route_via_x(s: &mut Session, row_mm: i64, entry_x_nm: i64, points: &[(i64, i64)]) {
    let layer = copper_layers(s)[0];
    let start = [left_pad(s, row_mm), Point { x_nm: entry_x_nm, y_nm: row_mm * MM }];
    let points: Vec<_> = start.into_iter().chain(points.iter().map(|&(x_nm, y_nm)| Point { x_nm, y_nm })).collect();
    apply(s, ADD_TRACKS, json!({"layer":layer,"width_nm":WIDTH,"points":points}));
}

/// Route on front copper from left pad at `row_mm` through (8 mm, `row_mm`) and `points`.
fn route(s: &mut Session, row_mm: i64, points: &[(i64, i64)]) {
    route_via_x(s, row_mm, 8 * MM, points);
}

fn limit(classes: [Option<Uuid>; 2], layers: &str, gap_um: i64, length_mm: i64) -> Value {
    json!({"classes":classes,"layers":layers,"gap_nm":gap_um * 1_000,"length_nm":length_mm * MM})
}

/// Save parallel-run limits with a 0.10 mm clearance so 0.15 mm parallel spacing is clearance-clean.
fn set_rules_with_limits(s: &mut Session, clearance_nm: i64, runs: &[Value]) {
    let board = view(s).target.board;
    let values = Values { clearance_nm, ..Values::default() };
    apply(s, SET_RULES, json!({"board":board,"rules":values,"parallel_runs":runs}));
}

fn parallel_findings(s: &Session) -> Vec<Value> {
    let report = s.check_design(&json!({})).unwrap();
    report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"].as_str().unwrap().starts_with("parallel_run"))
        .cloned()
        .collect()
}

/// Two straight nets running 40 mm side by side at 0.15 mm edge-to-edge gap (width 0.25 mm,
/// centrelines 0.40 mm apart at y = 14.80 mm and y = 15.20 mm), with room beside both.
fn forty_mm_at_015() -> Session {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    s
}

/// Done test (Scope ruling 2933): a 40 mm run at 0.15 mm against a 20 mm limit (gap 0.20 mm).
/// Dry run (both default and explicit) changes nothing and proposes spacing 20 mm out to 0.20 mm;
/// applying is one undo step, makes `pcb.check_design` pass with zero parallel-run findings, and
/// one Undo restores the exact original tracks.
#[test]
fn forty_mm_run_at_015_against_20mm_limit_is_spaced_and_passes() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let initial = parallel_findings(&s);
    assert_eq!(initial.len(), 1, "expected 1 parallel-run finding before fix: {initial:#?}");
    assert!(initial[0]["message"].as_str().unwrap().contains("40.000 mm"), "{}", initial[0]["message"]);

    let rev_before = s.revision();
    let tracks_before = view(&s).tracks().to_vec();
    let nets = json!([net_target(&s, 0), net_target(&s, 1)]);

    // Default `dry_run` is true and must not mutate the board, revision or history.
    let preview_default = propose(&mut s, json!({"nets": nets})).unwrap();
    let preview_explicit = propose(&mut s, json!({"nets": nets, "dry_run": true})).unwrap();
    assert_eq!(s.revision(), rev_before);
    assert_eq!(view(&s).tracks(), tracks_before.as_slice());
    assert_eq!(preview_default, preview_explicit);

    let report = &preview_default["propose_parallel_run_fix"];
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["replace_track_path"]["added"], json!([]));
    let proposal = &report["proposal"];
    assert_eq!(proposal["target_gap_nm"], 200_000);
    assert_eq!(proposal["moved_length_nm"], 20 * MM);
    assert_eq!(proposal["before"]["length_nm"], 40 * MM);
    assert_eq!(proposal["before"]["gap_nm"], 150_000);
    assert!(proposal["after"]["length_nm"].as_i64().unwrap() <= 20 * MM, "{proposal:#}");
    assert_eq!(proposal["after"]["passes"], true);
    assert_eq!(parallel_findings(&s).len(), 1, "dry run must leave the violation untouched");

    // Apply in one undo step.
    let applied = s
        .execute(
            PROPOSE_PARALLEL_RUN_FIX,
            &json!({"nets": nets, "dry_run": false, "expected_revision": rev_before}),
        )
        .unwrap();
    assert_eq!(s.revision(), rev_before + 1, "apply must be exactly one history step");
    let applied_report = &applied["propose_parallel_run_fix"];
    assert_eq!(applied_report["dry_run"], false);
    assert!(!applied_report["replace_track_path"]["added"].as_array().unwrap().is_empty());
    assert_eq!(applied_report["proposal"], *proposal);

    // After apply, the DRC parallel-run check passes and introduces no clearance violations.
    let drc = s.check_design(&json!({})).unwrap();
    let violations = drc["violations"].as_array().unwrap();
    assert!(
        !violations.iter().any(|v| v["kind"] == "parallel_run" || v["kind"] == "clearance" || v["kind"] == "short"),
        "unexpected violations after apply: {violations:#?}"
    );

    // One Undo restores the original tracks and violation.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).tracks(), tracks_before.as_slice());
    assert_eq!(parallel_findings(&s).len(), 1);
}

/// Passing the `items` directly from a `parallel_run` DRC finding via `tracks` produces the same
/// spacing proposal and resolves the violation.
#[test]
fn addressing_by_tracks_from_drc_finding_resolves_violation() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let finding = &parallel_findings(&s)[0];
    let items = finding["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 2);

    let preview = propose(&mut s, json!({"tracks": items})).unwrap();
    assert_eq!(preview["propose_parallel_run_fix"]["proposal"]["target_gap_nm"], 200_000);
    assert_eq!(preview["propose_parallel_run_fix"]["proposal"]["moved_length_nm"], 20 * MM);

    propose(&mut s, json!({"tracks": items, "dry_run": false})).unwrap();
    assert!(parallel_findings(&s).is_empty());
}

/// With multiple applicable gap bands on the same layer:
/// - when both limits (0.20 mm / 20 mm and 0.30 mm / 30 mm) are violated by a 40 mm run at
///   0.15 mm, the proposal targets the 0.30 mm band so both limits pass;
/// - when only the narrower limit is violated (30 mm run against 0.20 mm / 20 mm and
///   0.30 mm / 35 mm), the proposal stops at the 0.20 mm band.
#[test]
fn two_limits_choose_smallest_gap_band_that_passes_both() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(
        &mut s,
        100_000,
        &[limit([None, None], "same", 200, 20), limit([None, None], "same", 300, 30)],
    );
    assert_eq!(parallel_findings(&s).len(), 2);
    let nets = json!([net_target(&s, 0), net_target(&s, 1)]);
    let reply = propose(&mut s, json!({"nets": nets, "dry_run": false})).unwrap();
    let proposal = &reply["propose_parallel_run_fix"]["proposal"];
    assert_eq!(proposal["target_gap_nm"], 300_000);
    assert_eq!(proposal["gap_bands_nm"], json!([200_000, 300_000]));
    assert!(parallel_findings(&s).is_empty(), "both limits must pass after spacing to 0.30 mm");

    // Now test a 30 mm run where 0.20 mm / 20 mm is violated but 0.30 mm / 35 mm already passes.
    let mut s2 = fixture(2);
    route(&mut s2, 5, &[(8 * MM, 14_800_000), (38 * MM, 14_800_000)]);
    route(&mut s2, 25, &[(8 * MM, 15_200_000), (38 * MM, 15_200_000)]);
    set_rules_with_limits(
        &mut s2,
        100_000,
        &[limit([None, None], "same", 200, 20), limit([None, None], "same", 300, 35)],
    );
    assert_eq!(parallel_findings(&s2).len(), 1);
    let nets2 = json!([net_target(&s2, 0), net_target(&s2, 1)]);
    let reply2 = propose(&mut s2, json!({"nets": nets2, "dry_run": false})).unwrap();
    assert_eq!(reply2["propose_parallel_run_fix"]["proposal"]["target_gap_nm"], 200_000);
    assert!(parallel_findings(&s2).is_empty());
}

/// When net 0's outward side is blocked by a third net, the planner automatically moves net 1;
/// explicitly requesting `move_net: net 0` refuses and names the blocking track. When both sides
/// are blocked, the refusal names the blocker.
#[test]
fn blocked_side_falls_back_and_no_room_refuses_naming_blocker() {
    let mut s = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1), (55, 30)]);
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    // Third net right above net 0 at y = 14.42 mm (edge gap 0.13 mm; moving net 0 up by 0.05 mm
    // drops edge gap to 0.08 mm < 0.10 mm clearance). Enter at x = 9 mm to clear net 0's stem.
    route_via_x(&mut s, 1, 9 * MM, &[(9 * MM, 14_420_000), (48 * MM, 14_420_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    // Requesting net 0 specifically refuses and names the blocking track.
    let err = propose(&mut s, json!({"nets": [net0, net1], "move_net": net0})).unwrap_err().to_string();
    assert!(err.contains("track ") && err.contains("clearance"), "{err}");

    // Without `move_net`, net 1 has room below and succeeds.
    let ok = propose(&mut s, json!({"nets": [net0, net1], "dry_run": true})).unwrap();
    assert_eq!(ok["propose_parallel_run_fix"]["proposal"]["after"]["passes"], true);

    // Block net 1's outer side too (y = 15.58 mm).
    route_via_x(&mut s, 30, 9 * MM, &[(9 * MM, 15_580_000), (48 * MM, 15_580_000)]);
    let err_both = propose(&mut s, json!({"nets": [net0, net1]})).unwrap_err().to_string();
    assert!(err_both.contains("track ") && err_both.contains("clearance"), "{err_both}");
}

/// Refusals cover locked tracks, neighbouring-layer limits, arc tracks in the stretch,
/// differential pairs, and pairs with no violation.
#[test]
fn refuses_locked_neighboring_arc_pair_and_no_violation() {
    // 1. No violation -> refused.
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 50)]);
    let nets = json!([net_target(&s, 0), net_target(&s, 1)]);
    let err = propose(&mut s, json!({"nets": nets})).unwrap_err().to_string();
    assert!(err.contains("do not violate"), "{err}");

    // 2. Locked tracks on both nets -> refused naming locked track.
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let all_tracks: Vec<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    let board = view(&s).target.board;
    apply(&mut s, SET_COPPER_LOCKED, json!({"board": board, "tracks": all_tracks, "locked": true}));
    let err = propose(&mut s, json!({"nets": nets})).unwrap_err().to_string();
    assert!(err.to_lowercase().contains("locked"), "{err}");

    // 3. Neighbouring-layer violation -> refused clearly.
    let mut nb = fixture(2);
    route(&mut nb, 5, &[(8 * MM, 15 * MM), (48 * MM, 15 * MM)]);
    route(&mut nb, 25, &[]);
    let via_at = Point { x_nm: 8 * MM, y_nm: 25 * MM };
    apply(&mut nb, ADD_VIA, json!({"at": via_at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000}));
    let back = copper_layers(&nb)[1];
    apply(
        &mut nb,
        ADD_TRACKS,
        json!({"layer": back, "width_nm": WIDTH, "points": [via_at, Point { x_nm: 10 * MM, y_nm: 25 * MM }, Point { x_nm: 10 * MM, y_nm: 15 * MM }, Point { x_nm: 48 * MM, y_nm: 15 * MM }]}),
    );
    set_rules_with_limits(&mut nb, 100_000, &[limit([None, None], "neighboring", 200, 10)]);
    assert_eq!(parallel_findings(&nb).len(), 1);
    let nb_nets = json!([net_target(&nb, 0), net_target(&nb, 1)]);
    let err = propose(&mut nb, json!({"nets": nb_nets})).unwrap_err().to_string();
    assert!(err.contains("neighbouring-layer"), "{err}");

    // 4. Arc track in the violating stretch -> refused clearly.
    let mut arc_s = fixture(2);
    let front = copper_layers(&arc_s)[0];
    let p0 = left_pad(&arc_s, 5);
    let p1 = left_pad(&arc_s, 25);
    apply(&mut arc_s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [p0, Point { x_nm: 20 * MM, y_nm: 5 * MM }]}));
    apply(&mut arc_s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [p1, Point { x_nm: 20 * MM, y_nm: 5_400_000 }]}));
    // Two concentric quarter-circle arcs, radius 20 mm and 19.6 mm (edge gap 0.15 mm, length > 30 mm).
    let arc_a = crate::fresh_id().unwrap();
    let arc_b = crate::fresh_id().unwrap();
    let arc_board = view(&arc_s).target.board;
    apply(
        &mut arc_s,
        SET_ARCS,
        json!({
            "board": arc_board,
            "arcs": [
                {"id": arc_a, "layer": front, "width_nm": WIDTH, "center": {"x_nm": 20 * MM, "y_nm": 25 * MM}, "start": {"x_nm": 20 * MM, "y_nm": 5 * MM}, "end": {"x_nm": 40 * MM, "y_nm": 25 * MM}, "direction": "clockwise"},
                {"id": arc_b, "layer": front, "width_nm": WIDTH, "center": {"x_nm": 20 * MM, "y_nm": 25 * MM}, "start": {"x_nm": 20 * MM, "y_nm": 5_400_000}, "end": {"x_nm": 39_600_000, "y_nm": 25 * MM}, "direction": "clockwise"}
            ]
        }),
    );
    set_rules_with_limits(&mut arc_s, 100_000, &[limit([None, None], "same", 200, 10)]);
    assert!(!parallel_findings(&arc_s).is_empty());
    let arc_nets = json!([net_target(&arc_s, 0), net_target(&arc_s, 1)]);
    let err = propose(&mut arc_s, json!({"nets": arc_nets})).unwrap_err().to_string();
    assert!(err.contains("arc"), "{err}");

    // 5. Differential pair -> refused clearly.
    let mut pair_s = forty_mm_at_015();
    set_rules_with_limits(&mut pair_s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let symbols: Vec<_> = pair_s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for symbol in [&symbols[0], &symbols[2]] {
        apply(&mut pair_s, PROMOTE, json!({"anchor":{"symbol":symbol,"terminal":"2"}}));
    }
    let persistent: Vec<_> = pair_s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    assert_eq!(persistent.len(), 2);
    apply(&mut pair_s, CREATE_PAIR, json!({"pair": new_pair_id().unwrap(), "name": "DIFF0", "positive": persistent[0], "negative": persistent[1]}));
    let project_id = pair_s.project().unwrap().id;
    let scope = pair_s.project().unwrap().net_scope();
    let pair_nets = json!([
        ClassTarget::Persistent { project: project_id, scope, net: persistent[0] },
        ClassTarget::Persistent { project: project_id, scope, net: persistent[1] },
    ]);
    let err = propose(&mut pair_s, json!({"nets": pair_nets})).unwrap_err().to_string();
    assert!(err.contains("differential pair"), "{err}");
}

/// Collinear split tracks forming one 40 mm run are spaced in one edit, and a barely-over-limit
/// run (20.1 mm vs 20 mm) as well as a 45-degree diagonal run self-verify and pass DRC.
#[test]
fn collinear_chain_barely_over_limit_and_diagonal_runs_pass() {
    // Collinear split chain: two 20 mm tracks end to end on net 0.
    let mut chain = fixture(2);
    route(&mut chain, 5, &[(8 * MM, 14_800_000), (28 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut chain, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    set_rules_with_limits(&mut chain, 100_000, &[limit([None, None], "same", 200, 20)]);
    assert_eq!(parallel_findings(&chain).len(), 1);
    let nets = json!([net_target(&chain, 0), net_target(&chain, 1)]);
    propose(&mut chain, json!({"nets": nets, "dry_run": false})).unwrap();
    assert!(parallel_findings(&chain).is_empty(), "collinear chain fix must clear DRC");

    // Barely over limit: 20.02 mm run against 20.00 mm limit.
    let mut barely = fixture(2);
    route(&mut barely, 5, &[(8 * MM, 14_800_000), (28_020_000, 14_800_000)]);
    route(&mut barely, 25, &[(8 * MM, 15_200_000), (28_020_000, 15_200_000)]);
    set_rules_with_limits(&mut barely, 100_000, &[limit([None, None], "same", 200, 20)]);
    assert_eq!(parallel_findings(&barely).len(), 1);
    let nets = json!([net_target(&barely, 0), net_target(&barely, 1)]);
    propose(&mut barely, json!({"nets": nets, "dry_run": false})).unwrap();
    assert!(parallel_findings(&barely).is_empty(), "barely-over-limit fix must clear DRC");

    // Diagonal 45-degree parallel run: two parallel tracks running along (1, 1) for ~42.4 mm at
    // ~0.15 mm edge gap (centreline perpendicular distance 400_000 nm => offset (-282_843, 282_843)).
    let mut diag = fixture(2);
    route(&mut diag, 5, &[(10 * MM, 10 * MM), (40 * MM, 40 * MM)]);
    route(&mut diag, 25, &[(10 * MM - 282_843, 10 * MM + 282_843), (40 * MM - 282_843, 40 * MM + 282_843)]);
    set_rules_with_limits(&mut diag, 100_000, &[limit([None, None], "same", 200, 20)]);
    assert_eq!(parallel_findings(&diag).len(), 1);
    let nets = json!([net_target(&diag, 0), net_target(&diag, 1)]);
    propose(&mut diag, json!({"nets": nets, "dry_run": false})).unwrap();
    assert!(parallel_findings(&diag).is_empty(), "diagonal parallel-run fix must clear DRC");
}

/// Stepped `prepare_copper_edit` produces the exact same report as direct `execute`, and the
/// planner refuses to resolve one parallel-run violation by introducing a new one against a third net.
#[test]
fn stepped_copper_job_matches_direct_and_avoids_new_third_net_violation() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let params = json!({"nets": [net_target(&s, 0), net_target(&s, 1)], "dry_run": true, "expected_revision": s.revision()});
    let direct = s.execute(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    while !job.step(7) {}
    let prepared = job.take_result().unwrap().unwrap();
    let (_, stepped) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(stepped.unwrap(), direct);

    // Third net placed at y = 14.32 mm: initially 0.23 mm edge gap from net 0 (safe under 0.20 mm limit),
    // but moving net 0 up by 0.05 mm brings it to 0.18 mm < 0.20 mm for 20 mm. With a 10 mm limit
    // at 0.20 mm, moving net 0 would create a new parallel-run violation with net 2, so `move_net: net 0`
    // must refuse rather than trade one violation for another!
    let mut s3 = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1)]);
    route(&mut s3, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s3, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    route_via_x(&mut s3, 1, 9 * MM, &[(9 * MM, 14_320_000), (48 * MM, 14_320_000)]);
    set_rules_with_limits(&mut s3, 100_000, &[limit([None, None], "same", 200, 10)]);
    assert_eq!(parallel_findings(&s3).len(), 1);
    let nets3 = json!([net_target(&s3, 0), net_target(&s3, 1)]);
    let move0 = net_target(&s3, 0);
    let err = propose(&mut s3, json!({"nets": nets3, "move_net": move0})).unwrap_err().to_string();
    assert!(err.contains("parallel-run limit"), "{err}");
    // Without `move_net`, net 1 moves downward cleanly and DRC has 0 findings!
    propose(&mut s3, json!({"nets": nets3, "dry_run": false})).unwrap();
    assert!(parallel_findings(&s3).is_empty());
}
