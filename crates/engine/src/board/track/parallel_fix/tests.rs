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
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"].as_str().unwrap().starts_with("parallel_run")).cloned().collect()
}

/// Two straight nets running 40 mm side by side at 0.15 mm edge-to-edge gap (width 0.25 mm,
/// centrelines 0.40 mm apart at y = 14.80 mm and y = 15.20 mm), with room beside both.
fn forty_mm_at_015() -> Session {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    s
}

/// A 40 mm run at a 0.15 mm gap exceeds the 20 mm limit for gaps below 0.20 mm.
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
    let applied = s.execute(PROPOSE_PARALLEL_RUN_FIX, &json!({"nets": nets, "dry_run": false, "expected_revision": rev_before})).unwrap();
    assert_eq!(s.revision(), rev_before + 1, "apply must be exactly one history step");
    let applied_report = &applied["propose_parallel_run_fix"];
    assert_eq!(applied_report["dry_run"], false);
    let added_ids: BTreeSet<Uuid> =
        applied_report["replace_track_path"]["added"].as_array().unwrap().iter().map(|v| serde_json::from_value(v.clone()).unwrap()).collect();
    assert!(!added_ids.is_empty());
    assert_eq!(applied_report["proposal"], *proposal);

    // Independently verify the applied board tracks: the moved path must place a full 20 mm
    // straight segment at >= 0.20 mm copper-edge gap from the opposing net's parallel track,
    // flanked by two 45-degree transitions.
    let current_tracks = view(&s).tracks();
    let other_track = current_tracks
        .iter()
        .find(|t| !added_ids.contains(&t.id) && (dist_nm(t.start, t.end) - 40. * MM as f64).abs() < 1.)
        .expect("unmoved opposing 40 mm track must remain on the board");
    let added_tracks: Vec<&Track> = current_tracks.iter().filter(|t| added_ids.contains(&t.id)).collect();
    let at_gap_segments: Vec<&Track> = added_tracks
        .iter()
        .copied()
        .filter(|t| t.start.y_nm == t.end.y_nm && shifted_edge_gap_to_track(t.start, t.end, t.width_nm, other_track) + 0.01 >= 200_000.)
        .collect();
    assert_eq!(at_gap_segments.len(), 1, "expected one straight segment at the 0.20 mm gap: {added_tracks:#?}");
    assert_eq!(dist_nm(at_gap_segments[0].start, at_gap_segments[0].end).round() as i64, 20 * MM);
    let gap = shifted_edge_gap_to_track(at_gap_segments[0].start, at_gap_segments[0].end, at_gap_segments[0].width_nm, other_track);
    assert!((gap - 200_000.).abs() < 1., "expected exact 200_000 nm edge gap, got {gap}");
    let transitions: Vec<&Track> =
        added_tracks.iter().copied().filter(|t| (t.end.x_nm - t.start.x_nm).abs() == (t.end.y_nm - t.start.y_nm).abs() && t.start != t.end).collect();
    assert_eq!(transitions.len(), 2, "expected two 45-degree transition segments: {added_tracks:#?}");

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
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20), limit([None, None], "same", 300, 30)]);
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
    set_rules_with_limits(&mut s2, 100_000, &[limit([None, None], "same", 200, 20), limit([None, None], "same", 300, 35)]);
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

/// Neighbouring-layer parallel-run violations preview without mutating, apply in one undo step
/// using the mover's physical layer for clearance checks, place the full excess length at the
/// target planar gap, pass DRC, and restore cleanly on one Undo. Works for both overlapping and
/// offset adjacent-layer runs, whether addressed by `nets` or by `tracks` from the DRC finding.
#[test]
fn neighboring_layer_violation_previews_applies_passes_drc_and_undoes() {
    // Case A: Overlapping front/back run (38 mm at 0 nm planar gap vs 0.20 mm / 10 mm limit).
    let mut nb = fixture(2);
    let front = copper_layers(&nb)[0];
    let back = copper_layers(&nb)[1];
    route(&mut nb, 5, &[(8 * MM, 15 * MM), (48 * MM, 15 * MM)]);
    route(&mut nb, 25, &[]);
    let via_at = Point { x_nm: 8 * MM, y_nm: 25 * MM };
    apply(&mut nb, ADD_VIA, json!({"at": via_at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000}));
    apply(
        &mut nb,
        ADD_TRACKS,
        json!({"layer": back, "width_nm": WIDTH, "points": [via_at, Point { x_nm: 10 * MM, y_nm: 25 * MM }, Point { x_nm: 10 * MM, y_nm: 15 * MM }, Point { x_nm: 48 * MM, y_nm: 15 * MM }]}),
    );
    set_rules_with_limits(&mut nb, 100_000, &[limit([None, None], "neighboring", 200, 10)]);
    let initial = parallel_findings(&nb);
    assert_eq!(initial.len(), 1, "expected 1 neighbouring-layer finding: {initial:#?}");
    let finding_items = initial[0]["items"].clone();

    let rev_before = nb.revision();
    let tracks_before = view(&nb).tracks().to_vec();
    let nb_nets = json!([net_target(&nb, 0), net_target(&nb, 1)]);

    // Preview by `nets` and by `tracks` from the DRC finding must both work without mutating.
    let preview_nets = propose(&mut nb, json!({"nets": nb_nets})).unwrap();
    let preview_tracks = propose(&mut nb, json!({"tracks": finding_items})).unwrap();
    assert_eq!(nb.revision(), rev_before);
    assert_eq!(view(&nb).tracks(), tracks_before.as_slice());

    let proposal = &preview_nets["propose_parallel_run_fix"]["proposal"];
    assert_eq!(proposal["layers"], "neighboring");
    assert_eq!(proposal["violation_layers"], json!([front, back]));
    assert_eq!(proposal["target_gap_nm"], 200_000);
    assert_eq!(proposal["moved_length_nm"], 28 * MM);
    assert_eq!(proposal["after"]["passes"], true);
    assert_eq!(preview_tracks["propose_parallel_run_fix"]["proposal"]["layers"], "neighboring");
    assert_eq!(preview_tracks["propose_parallel_run_fix"]["proposal"]["target_gap_nm"], 200_000);

    // Apply in one undo step and independently verify the moved segment's planar gap and length.
    let applied = nb.execute(PROPOSE_PARALLEL_RUN_FIX, &json!({"nets": nb_nets, "dry_run": false, "expected_revision": rev_before})).unwrap();
    assert_eq!(nb.revision(), rev_before + 1);
    let added_ids: BTreeSet<Uuid> = applied["propose_parallel_run_fix"]["replace_track_path"]["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| serde_json::from_value(v.clone()).unwrap())
        .collect();
    let mover_layer: Uuid = serde_json::from_value(applied["propose_parallel_run_fix"]["proposal"]["layer"].clone()).unwrap();
    let current_tracks = view(&nb).tracks();
    let opposing = current_tracks
        .iter()
        .find(|t| t.layer != mover_layer && t.start.y_nm == 15 * MM && t.end.y_nm == 15 * MM)
        .expect("opposing track on the adjacent layer must remain");
    let at_gap: Vec<&Track> = current_tracks
        .iter()
        .filter(|t| {
            added_ids.contains(&t.id)
                && t.layer == mover_layer
                && t.start.y_nm == t.end.y_nm
                && shifted_edge_gap_to_track(t.start, t.end, t.width_nm, opposing) + 0.01 >= 200_000.
        })
        .collect();
    assert_eq!(at_gap.len(), 1, "expected one straight segment on {mover_layer} at >= 0.20 mm planar gap");
    assert_eq!(dist_nm(at_gap[0].start, at_gap[0].end).round() as i64, 28 * MM);

    let drc = nb.check_design(&json!({})).unwrap();
    let violations = drc["violations"].as_array().unwrap();
    assert!(
        !violations.iter().any(|v| v["kind"] == "parallel_run" || v["kind"] == "clearance" || v["kind"] == "short"),
        "unexpected violations after neighbouring-layer apply: {violations:#?}"
    );

    // One Undo restores exact original tracks and finding.
    nb.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&nb).tracks(), tracks_before.as_slice());
    assert_eq!(parallel_findings(&nb).len(), 1);

    // Case B: Physical-layer clearance check on mover's layer — block one side of net 0 on `front`,
    // and verify the planner routes around it cleanly on `front` (opposite side) without violating clearance.
    let mut blocked = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1)]);
    let front_b = copper_layers(&blocked)[0];
    let back_b = copper_layers(&blocked)[1];
    route(&mut blocked, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut blocked, 25, &[]);
    let via_b = Point { x_nm: 8 * MM, y_nm: 25 * MM };
    apply(&mut blocked, ADD_VIA, json!({"at": via_b, "via_diameter_nm": 600_000, "via_drill_nm": 300_000}));
    apply(
        &mut blocked,
        ADD_TRACKS,
        json!({"layer": back_b, "width_nm": WIDTH, "points": [via_b, Point { x_nm: 8 * MM, y_nm: 15_200_000 }, Point { x_nm: 48 * MM, y_nm: 15_200_000 }]}),
    );
    // Place a blocker track on `front` right above net 0 (y = 14.42 mm) so shifting net 0 upward fails front clearance.
    route_via_x(&mut blocked, 1, 9 * MM, &[(9 * MM, 14_420_000), (48 * MM, 14_420_000)]);
    set_rules_with_limits(&mut blocked, 100_000, &[limit([None, None], "neighboring", 200, 20)]);
    assert_eq!(parallel_findings(&blocked).len(), 1);
    let move0 = net_target(&blocked, 0);
    let nets_b = json!([move0.clone(), net_target(&blocked, 1)]);
    let reply = propose(&mut blocked, json!({"nets": nets_b, "move_net": move0, "dry_run": false})).unwrap();
    assert_eq!(reply["propose_parallel_run_fix"]["proposal"]["layer"], json!(front_b));
    assert_eq!(reply["propose_parallel_run_fix"]["proposal"]["moved_length_nm"], 20 * MM);
    let drc_b = blocked.check_design(&json!({})).unwrap();
    let violations_b = drc_b["violations"].as_array().unwrap();
    assert!(
        !violations_b.iter().any(|v| v["kind"] == "parallel_run" || v["kind"] == "clearance" || v["kind"] == "short"),
        "unexpected violations after neighbouring-layer fallback apply: {violations_b:#?}"
    );
}

/// Refusals cover locked tracks (trying the other side when only one side is locked), arc tracks
/// in the stretch, differential pairs, and pairs with no violation.
#[test]
fn refuses_locked_arc_pair_and_no_violation() {
    // 1. No violation -> refused.
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 50)]);
    let nets = json!([net_target(&s, 0), net_target(&s, 1)]);
    let err = propose(&mut s, json!({"nets": nets})).unwrap_err().to_string();
    assert!(err.contains("do not violate"), "{err}");

    // 2. Locking only net 0's tracks falls back to moving net 1; locking both nets refuses naming a locked track.
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let board = view(&s).target.board;
    let net0_tracks: Vec<Uuid> = view(&s).tracks().iter().filter(|t| t.start.y_nm <= 14_800_000 && t.end.y_nm <= 14_800_000).map(|t| t.id).collect();
    apply(&mut s, SET_COPPER_LOCKED, json!({"board": board, "tracks": net0_tracks, "locked": true}));
    let fallback = propose(&mut s, json!({"nets": nets, "dry_run": true})).unwrap();
    assert_eq!(fallback["propose_parallel_run_fix"]["proposal"]["after"]["passes"], true);
    let all_tracks: Vec<Uuid> = view(&s).tracks().iter().map(|t| t.id).collect();
    apply(&mut s, SET_COPPER_LOCKED, json!({"board": board, "tracks": all_tracks, "locked": true}));
    let err = propose(&mut s, json!({"nets": nets})).unwrap_err().to_string();
    assert!(err.to_lowercase().contains("locked"), "{err}");

    // 3. Arc track in the violating stretch -> refused clearly.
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

    // 4. Differential pair -> refused clearly.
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

/// When two horizontal tracks sit 1 nm inside the rule's `gap_nm` (`shift_nm == 1`), moved
/// segments must still be checked for copper clearance (and straight shifted segments must not
/// be skipped or misclassified as jogs); a third-net blocker at exact board clearance must refuse
/// `move_net` with a clearance error while allowing the unblocked side to move by 1 nm.
#[test]
fn one_nm_axis_aligned_shift_still_enforces_clearance() {
    let mut s = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1)]);
    // Net 0 at y = 14.800_000 mm and net 1 at y = 15.249_999 mm -> 199_999 nm copper-edge gap
    // (1 nm inside the 200_000 nm rule gap, so shift_nm == 1).
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_249_999), (48 * MM, 15_249_999)]);
    // Third-net blocker at y = 14.450_000 mm (exact 100_000 nm board clearance above net 0),
    // spanning x = 23..33 mm so it overlaps both End and Start anchors without violating the 20 mm rule.
    route_via_x(&mut s, 1, 23 * MM, &[(23 * MM, 14_450_000), (33 * MM, 14_450_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);

    let drc_before = s.check_design(&json!({})).unwrap();
    let violations_before = drc_before["violations"].as_array().unwrap();
    assert!(
        !violations_before.iter().any(|v| v["kind"] == "clearance" || v["kind"] == "short"),
        "expected clean initial clearance: {violations_before:#?}"
    );
    assert_eq!(parallel_findings(&s).len(), 1);

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    let err = propose(&mut s, json!({"nets": [net0.clone(), net1.clone()], "move_net": net0})).unwrap_err().to_string();
    assert!(err.contains("track ") && err.contains("clearance"), "expected clearance refusal on 1 nm shift, got: {err}");

    // Without `move_net`, net 1 shifts downward by 1 nm cleanly and DRC passes with zero clearance/parallel violations.
    let applied = propose(&mut s, json!({"nets": [net0, net1], "dry_run": false})).unwrap();
    let proposal = &applied["propose_parallel_run_fix"]["proposal"];
    assert_eq!(proposal["offset_nm"], 1);
    assert_eq!(proposal["target_gap_nm"], 200_000);
    let drc_after = s.check_design(&json!({})).unwrap();
    let violations_after = drc_after["violations"].as_array().unwrap();
    assert!(
        !violations_after.iter().any(|v| v["kind"] == "parallel_run" || v["kind"] == "clearance" || v["kind"] == "short"),
        "unexpected violations after 1 nm fallback apply: {violations_after:#?}"
    );
}

/// Brand-new parallel-run violations of <= 1 nm against a zero-length limit must be refused
/// (no grace margin unless a pre-existing violation existed) for both third-net regressions and
/// paired-net other-layer regressions.
#[test]
fn brand_new_one_nm_regression_against_zero_length_limit_is_refused() {
    // Case A: third-net brand-new 1 nm neighbouring-layer regression against a length_nm == 0 limit.
    let mut s = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1)]);
    let back = copper_layers(&s)[1];
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    route_via_x(&mut s, 1, 28 * MM, &[]);
    let via_third = Point { x_nm: 28 * MM, y_nm: MM };
    apply(&mut s, ADD_VIA, json!({"at": via_third, "via_diameter_nm": 600_000, "via_drill_nm": 300_000}));
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer": back, "width_nm": WIDTH, "points": [via_third, Point { x_nm: 28 * MM, y_nm: 14_320_000 }, Point { x_nm: 28 * MM + 1, y_nm: 14_320_000 }]}),
    );
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20), limit([None, None], "neighboring", 200, 0)]);
    assert_eq!(parallel_findings(&s).len(), 1);

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    let err = propose(&mut s, json!({"nets": [net0.clone(), net1.clone()], "move_net": net0})).unwrap_err().to_string();
    assert!(err.contains("parallel-run limit"), "expected third-net parallel-run refusal, got: {err}");
    propose(&mut s, json!({"nets": [net0, net1], "dry_run": false})).unwrap();
    assert!(parallel_findings(&s).is_empty());

    // Case B: paired-net brand-new 1 nm neighbouring-layer regression against a length_nm == 0 limit.
    let mut s2 = fixture(2);
    let back2 = copper_layers(&s2)[1];
    route(&mut s2, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s2, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    let via_pair = Point { x_nm: 8 * MM, y_nm: 25 * MM };
    apply(&mut s2, ADD_VIA, json!({"at": via_pair, "via_diameter_nm": 600_000, "via_drill_nm": 300_000}));
    apply(
        &mut s2,
        ADD_TRACKS,
        json!({"layer": back2, "width_nm": WIDTH, "points": [via_pair, Point { x_nm: 28 * MM, y_nm: 25 * MM }, Point { x_nm: 28 * MM, y_nm: 14_320_000 }, Point { x_nm: 28 * MM + 1, y_nm: 14_320_000 }]}),
    );
    set_rules_with_limits(&mut s2, 100_000, &[limit([None, None], "same", 200, 20), limit([None, None], "neighboring", 200, 0)]);
    assert_eq!(parallel_findings(&s2).len(), 1);

    let pair0 = net_target(&s2, 0);
    let pair1 = net_target(&s2, 1);
    let err2 = propose(&mut s2, json!({"nets": [pair0.clone(), pair1.clone()], "move_net": pair0})).unwrap_err().to_string();
    assert!(
        err2.contains("neighbouring-layer parallel-run limit with the paired net"),
        "expected paired-net neighbouring-layer refusal, got: {err2}"
    );
    propose(&mut s2, json!({"nets": [pair0, pair1], "dry_run": false})).unwrap();
    assert!(parallel_findings(&s2).is_empty());
}

/// Net-class `edge_clearance_nm` overrides enforced by DRC must also be enforced by
/// `check_candidate_space`: when net 0 sits clear of its stricter class edge clearance before
/// moving but shifting outward crosses it, `move_net: net 0` refuses with an edge-clearance error
/// while fallback to net 1 succeeds with zero `edge_clearance` or `parallel_run` DRC violations.
#[test]
fn net_class_edge_clearance_override_is_enforced() {
    let mut s = fixture_with_pairs(2, &[(55, 20), (55, 30)]);
    // Board outline y = 12..72 mm, x = 0..60 mm (board default edge clearance is 0.30 mm).
    crate::board::drc::tests::outline_square(&mut s, 0, 12, 60);
    // Net 0 horizontal track at y = 14.800 mm (top copper edge 14.675 mm -> 2.675 mm from y = 12 mm).
    // Route net 0 down at x = 7 mm so it does not cross net 1's entry at x = 8 mm.
    route_via_x(&mut s, 20, 7 * MM, &[(7 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    // Net 1 horizontal track at y = 15.200 mm -> 0.150 mm edge-to-edge gap for 40 mm.
    route_via_x(&mut s, 30, 8 * MM, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);

    // Assign net 0 to a class with 2.65 mm edge clearance: initially clean (2.675 mm > 2.65 mm),
    // but shifting net 0 outward by 0.05 mm brings its top edge to 2.625 mm < 2.65 mm.
    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    apply(&mut s, crate::net_classes::CREATE, json!({"name": "EdgeStrict", "rules": {"edge_clearance_nm": 2_650_000}}));
    let class_id = s.project().unwrap().net_classes().definitions[0].id;
    apply(&mut s, crate::nets::SET_CLASSES, json!({"target": net0, "classes": [class_id]}));

    let drc_before = s.check_design(&json!({})).unwrap();
    let violations_before = drc_before["violations"].as_array().unwrap();
    assert!(!violations_before.iter().any(|v| v["kind"] == "edge_clearance"), "expected clean initial edge clearance: {violations_before:#?}");
    assert_eq!(parallel_findings(&s).len(), 1);

    let err = propose(&mut s, json!({"nets": [net0.clone(), net1.clone()], "move_net": net0})).unwrap_err().to_string();
    assert!(err.contains("edge clearance") && err.contains("2650000"), "expected net-class edge-clearance refusal, got: {err}");

    // Without `move_net`, net 1 shifts downward away from the y = 12 mm edge cleanly.
    propose(&mut s, json!({"nets": [net0, net1], "dry_run": false})).unwrap();
    let drc_after = s.check_design(&json!({})).unwrap();
    let violations_after = drc_after["violations"].as_array().unwrap();
    assert!(
        !violations_after.iter().any(|v| v["kind"] == "edge_clearance" || v["kind"] == "parallel_run"),
        "unexpected edge_clearance or parallel_run violation after fallback: {violations_after:#?}"
    );
}

/// Canceling a `CopperEditJob` via `cancellation()` aborts parallel-run planning without mutating
/// the board, and `parallel_fix::plan` itself honors a set `AtomicBool` immediately.
#[test]
fn canceled_copper_job_aborts_parallel_run_planning() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let rev_before = s.revision();
    let params = json!({"nets": [net_target(&s, 0), net_target(&s, 1)], "dry_run": false, "expected_revision": rev_before});

    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    job.cancellation().store(true, Ordering::Release);
    assert!(job.step(usize::MAX));
    assert!(job.take_result().unwrap().is_none());
    assert_eq!(s.revision(), rev_before);
    assert_eq!(parallel_findings(&s).len(), 1);

    // Also verify `parallel_fix::plan` honors `canceled` directly when invoked with the flag set.
    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let err = match plan(prep.source(), &params, &AtomicBool::new(true)) {
        Err(err) => err,
        Ok(_) => panic!("expected Unavailable cancellation error"),
    };
    assert!(matches!(err, CommandError::Unavailable(ref msg) if msg.contains("canceled")), "expected Unavailable cancellation error, got: {err:?}");
}

/// A multi-segment unresolvable run (more than `MAX_CANDIDATE_RUNS` segments of alternating width
/// across multiple violated gap bands) is bounded by `MAX_CANDIDATE_RUNS` and `MAX_VERIFY_TRIALS`
/// and refuses cleanly once the verification trial cap is reached.
#[test]
fn multi_segment_unresolvable_run_refuses_within_bounded_trials() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    // Net 0: 40 consecutive 1 mm segments along y = 14.800 mm with alternating widths so they do
    // not merge into a single uniform-width collinear chain; moving any single 1 mm segment leaves
    // 39 mm > 10 mm of parallel run.
    let pad = left_pad(&s, 5);
    let mut prev = Point { x_nm: 8 * MM, y_nm: 14_800_000 };
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [pad, Point { x_nm: 8 * MM, y_nm: 5 * MM }, prev]}));
    for i in 0..40_i64 {
        let next = Point { x_nm: (9 + i) * MM, y_nm: 14_800_000 };
        let w = if i % 2 == 0 { WIDTH } else { WIDTH + 2_000 };
        apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": w, "points": [prev, next]}));
        prev = next;
    }
    // Net 1: straight 40 mm track at y = 15.200 mm.
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    // One violated 200 um / 10 mm limit plus a wider non-violated 300 um / 50 mm band so
    // `target_gap_bands` yields two bands and 32 capped runs * 2 anchors * 2 bands > MAX_VERIFY_TRIALS (64).
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 10), limit([None, None], "same", 300, 50)]);
    assert!(!parallel_findings(&s).is_empty());

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    let err = propose(&mut s, json!({"nets": [net0.clone(), net1], "move_net": net0})).unwrap_err().to_string();
    assert!(err.contains(&format!("{MAX_VERIFY_TRIALS}-trial verification limit")), "expected bounded verification trial-limit refusal, got: {err}");
}

/// Sparse split-net pair analysis must prune distant segments via per-layer spatial trees (both
/// same-layer and neighbouring-layer) instead of scanning the full Cartesian product, while still
/// detecting both same-layer and neighbouring-layer violations accurately.
#[test]
fn sparse_split_net_pair_analysis_prunes_distant_segments_for_same_and_neighboring() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    let back = copper_layers(&s)[1];

    // Net 0 on front: 40 mm close run at y = 14.800 mm, plus 140 distant 1 mm segments along y = 5 mm.
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    let mut net0_tail = vec![Point { x_nm: 8 * MM, y_nm: 5 * MM }, Point { x_nm: 100 * MM, y_nm: 5 * MM }];
    for i in 1..=140_i64 {
        net0_tail.push(Point { x_nm: (100 + i) * MM, y_nm: 5 * MM });
    }
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": net0_tail}));

    // Net 1 on front: 40 mm close run at y = 15.200 mm (0.15 mm edge gap from net 0), plus 140
    // distant 1 mm segments along y = 35 mm (so front layer exceeds Tree's 128-item R-tree cutoff).
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    let mut net1_front_tail =
        vec![Point { x_nm: 8 * MM, y_nm: 25 * MM }, Point { x_nm: 8 * MM, y_nm: 35 * MM }, Point { x_nm: 100 * MM, y_nm: 35 * MM }];
    for i in 1..=140_i64 {
        net1_front_tail.push(Point { x_nm: (100 + i) * MM, y_nm: 35 * MM });
    }
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": net1_front_tail}));

    // Net 1 on back: via at (8 mm, 25 mm), 38 mm overlapping neighbouring-layer run at y = 14.800 mm,
    // plus 140 distant 1 mm segments along y = 45 mm (so back layer also exceeds the R-tree cutoff).
    let via_at = Point { x_nm: 8 * MM, y_nm: 25 * MM };
    apply(&mut s, ADD_VIA, json!({"at": via_at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000}));
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer": back, "width_nm": WIDTH, "points": [via_at, Point { x_nm: 10 * MM, y_nm: 25 * MM }, Point { x_nm: 10 * MM, y_nm: 14_800_000 }, Point { x_nm: 48 * MM, y_nm: 14_800_000 }]}),
    );
    let mut net1_back_tail = vec![via_at, Point { x_nm: 8 * MM, y_nm: 45 * MM }, Point { x_nm: 100 * MM, y_nm: 45 * MM }];
    for i in 1..=140_i64 {
        net1_back_tail.push(Point { x_nm: (100 + i) * MM, y_nm: 45 * MM });
    }
    apply(&mut s, ADD_TRACKS, json!({"layer": back, "width_nm": WIDTH, "points": net1_back_tail}));

    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20), limit([None, None], "neighboring", 200, 20)]);

    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let canceled = AtomicBool::new(false);
    let req = resolve_request(&source.snapshot, view, &query, &json!({"nets": [net_target(&s, 0), net_target(&s, 1)]}), &canceled).unwrap();
    let (result, stats) = drc::parallel::analyze_pair_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &source.effective.parallel_runs,
        req.nets,
        &canceled,
        |_| {},
    );
    let analysis = result.expect("uncanceled sparse pair analysis should succeed");
    assert!(
        analysis.evaluations.iter().any(|e| e.limit.layers == ParallelLayers::Same && e.violated && (e.length_nm - 40. * MM as f64).abs() < 10_000.),
        "expected violated same-layer 40 mm evaluation, got: {:#?}",
        analysis.evaluations
    );
    assert!(
        analysis
            .evaluations
            .iter()
            .any(|e| e.limit.layers == ParallelLayers::Neighboring && e.violated && (e.length_nm - 38. * MM as f64).abs() < 10_000.),
        "expected violated neighbouring-layer 38 mm evaluation, got: {:#?}",
        analysis.evaluations
    );
    // Without spatial pruning, >= 140 * 280 = 39,200 pairs would be checked. With per-layer trees,
    // only the handful of segments near the close run become candidates.
    assert!(
        stats.candidate_pairs <= 16,
        "expected per-layer spatial pruning to keep candidate pairs tiny, got {} (limit_measurements={})",
        stats.candidate_pairs,
        stats.limit_measurements
    );
}

/// Even in a dense neighbourhood where spatial filtering returns many nearby pairs, flipping
/// `canceled` mid-measurement must stop `analyze_pair` within one bounded batch of
/// `PAIR_ANALYSIS_CANCEL_BATCH` work units and propagate `AnalysisCanceled` instead of returning
/// partial results.
#[test]
fn dense_pair_analysis_cancels_within_bounded_measurement_batch() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];

    // Connect both nets to a dense 20x20 neighbourhood: 20 parallel 2 mm segments on net 0 near
    // y = 14.800 mm and 20 parallel 2 mm segments on net 1 near y = 15.200 mm (edge gap <= 0.23 mm).
    route(&mut s, 5, &[(8 * MM, 14_800_000)]);
    for i in 0..20_i64 {
        let y = 14_800_000 - i * 2_000;
        apply(
            &mut s,
            ADD_TRACKS,
            json!({"layer": front, "width_nm": WIDTH, "points": [Point { x_nm: 8 * MM, y_nm: 14_800_000 }, Point { x_nm: 10 * MM, y_nm: y }, Point { x_nm: 12 * MM, y_nm: y }]}),
        );
    }
    route(&mut s, 25, &[(8 * MM, 15_200_000)]);
    for i in 0..20_i64 {
        let y = 15_200_000 + i * 2_000;
        apply(
            &mut s,
            ADD_TRACKS,
            json!({"layer": front, "width_nm": WIDTH, "points": [Point { x_nm: 8 * MM, y_nm: 15_200_000 }, Point { x_nm: 10 * MM, y_nm: y }, Point { x_nm: 12 * MM, y_nm: y }]}),
        );
    }
    set_rules_with_limits(
        &mut s,
        100_000,
        &[
            limit([None, None], "same", 300, 1),
            limit([None, None], "same", 350, 1),
            limit([None, None], "same", 400, 1),
            limit([None, None], "same", 450, 1),
        ],
    );

    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let uncanceled = AtomicBool::new(false);
    let req = resolve_request(&source.snapshot, view, &query, &json!({"nets": [net_target(&s, 0), net_target(&s, 1)]}), &uncanceled).unwrap();

    // Baseline: uncanceled dense analysis performs far more than one cancel batch of measurements.
    let (full_res, full_stats) = drc::parallel::analyze_pair_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &source.effective.parallel_runs,
        req.nets,
        &uncanceled,
        |_| {},
    );
    let full = full_res.expect("uncanceled dense analysis should succeed");
    assert!(full.evaluations.iter().any(|e| e.violated), "expected violated dense parallel run");
    assert!(
        full_stats.limit_measurements > drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH * 4,
        "fixture must exceed multiple cancel batches, got {}",
        full_stats.limit_measurements
    );

    // Trigger cancellation on the very first measurement; analysis must abort within one batch
    // and return Err(AnalysisCanceled) rather than partial passing results.
    let canceled = AtomicBool::new(false);
    let (cancel_res, cancel_stats) = drc::parallel::analyze_pair_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &source.effective.parallel_runs,
        req.nets,
        &canceled,
        |stats| {
            if stats.limit_measurements == 1 {
                canceled.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(cancel_res.unwrap_err(), drc::parallel::AnalysisCanceled);
    assert!(
        cancel_stats.limit_measurements <= drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH + 1,
        "expected abort within one batch ({} + 1), got {} measurements",
        drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH,
        cancel_stats.limit_measurements
    );
    assert!(cancel_stats.cancel_checks >= 2, "expected mid-measurement cancellation check, got {}", cancel_stats.cancel_checks);

    // Third-net violation scan must also propagate cancellation mid-scan even when every spatial
    // candidate is skipped (`second.net == net` or `second.net == exclude_other`, zero measurements).
    let (third_full_res, third_full_stats) = drc::parallel::net_violations_excluding_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &source.effective.parallel_runs,
        req.nets[0],
        req.nets[1],
        &uncanceled,
        |_| {},
    );
    assert!(third_full_res.expect("uncanceled third-net scan should succeed").is_empty());
    assert_eq!(third_full_stats.limit_measurements, 0, "all candidates belong to net or exclude_other");
    assert!(
        third_full_stats.candidate_pairs > drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH * 2,
        "skipped-candidate fixture must exceed multiple cancel batches, got {}",
        third_full_stats.candidate_pairs
    );

    let skipped_canceled = AtomicBool::new(false);
    let (third_cancel_res, third_cancel_stats) = drc::parallel::net_violations_excluding_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &source.effective.parallel_runs,
        req.nets[0],
        req.nets[1],
        &skipped_canceled,
        |stats| {
            if stats.candidate_pairs == 1 {
                skipped_canceled.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(third_cancel_res.unwrap_err(), drc::parallel::AnalysisCanceled);
    assert_eq!(third_cancel_stats.limit_measurements, 0);
    assert!(
        third_cancel_stats.candidate_pairs <= drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH + 1,
        "expected skipped-candidate abort within one batch ({} + 1), got {} candidate visits",
        drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH,
        third_cancel_stats.candidate_pairs
    );
    assert!(third_cancel_stats.cancel_checks >= 3, "expected mid-scan cancellation check, got {}", third_cancel_stats.cancel_checks);

    // When no saved limit can cover `net`, `net_violations_excluding` must short-circuit before
    // querying any spatial candidates.
    apply(&mut s, crate::net_classes::CREATE, json!({"name": "UnusedClass", "rules": {}}));
    let unused_class = s.project().unwrap().net_classes().definitions[0].id;
    set_rules_with_limits(&mut s, 100_000, &[limit([Some(unused_class), Some(unused_class)], "same", 450, 1)]);
    let prep_unused = s.copper_preparation(target).unwrap();
    let source_unused = prep_unused.source();
    let view_unused = source_unused.snapshot.board_view(source_unused.target).unwrap();
    let query_unused = ClearanceQuery::for_source(source_unused).unwrap();
    let (unused_res, unused_stats) = drc::parallel::net_violations_excluding_observed(
        view_unused,
        query_unused.geometry(),
        query_unused.authority().class_rules(),
        &source_unused.effective.parallel_runs,
        req.nets[0],
        req.nets[1],
        &uncanceled,
        |_| {},
    );
    assert!(unused_res.expect("non-matching class scan should succeed").is_empty());
    assert_eq!(unused_stats.candidate_pairs, 0, "limits that cannot cover `net` must not widen reach or scan candidates");
}

/// Skipping a missing class must not renumber later limits in the third-net regression map.
#[test]
fn net_violations_preserve_saved_index_after_unavailable_limit() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let front = copper_layers(&s)[0];
    let prep = s.copper_preparation(s.project().unwrap().board_target().unwrap()).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let canceled = AtomicBool::new(false);
    let params = json!({"nets": [net_target(&s, 0), net_target(&s, 1)]});
    let req = resolve_request(&source.snapshot, view, &query, &params, &canceled).unwrap();
    let valid = source.effective.parallel_runs[0];
    let mut unavailable = valid;
    unavailable.classes[0] = Some(Uuid::from_u128(1));
    let (result, _) = drc::parallel::net_violations_excluding_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &[unavailable, valid],
        req.nets[0],
        usize::MAX, // Exclude neither fixture net.
        &canceled,
        |_| {},
    );
    assert_eq!(result.unwrap().keys().copied().collect::<Vec<_>>(), [(1, req.nets[1], front, front)]);
}

/// `resolve_request` with `tracks` resolves track objects directly via `lands.len() + index`
/// and honors cooperative cancellation.
#[test]
fn resolve_request_tracks_uses_direct_lookup_and_honors_cancellation() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    route(&mut s, 5, &[(10 * MM, 15 * MM), (20 * MM, 15 * MM)]);
    route(&mut s, 25, &[(10 * MM, 16 * MM), (20 * MM, 16 * MM)]);

    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let track_ids: Vec<Uuid> = view.tracks().iter().map(|track| track.id).collect();
    assert!(track_ids.len() >= 2);

    let uncanceled = AtomicBool::new(false);
    let resolved =
        resolve_request(&source.snapshot, view, &query, &json!({"tracks": track_ids}), &uncanceled).expect("tracks resolve_request should succeed");
    assert_ne!(resolved.nets[0], resolved.nets[1]);
    assert_eq!(resolved.track_layers, BTreeSet::from([front]));

    let canceled = AtomicBool::new(true);
    let err = resolve_request(&source.snapshot, view, &query, &json!({"tracks": track_ids}), &canceled)
        .err()
        .expect("canceled resolve_request should fail");
    assert!(matches!(err, CommandError::Unavailable(_)), "expected Unavailable on cancellation, got: {err:?}");
}

/// On a board with more than `PAIR_ANALYSIS_CANCEL_BATCH` tracks, flipping `canceled` during
/// the initial piece scan must stop `net_violations_excluding` within one bounded scan batch
/// rather than scanning every track on the board first.
#[test]
fn net_violations_excluding_cancels_during_initial_board_scan_batch() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    let pad = left_pad(&s, 5);
    let mut prev = Point { x_nm: 8 * MM, y_nm: 5 * MM };
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [pad, prev]}));
    let total_segments = (drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH * 2 + 100) as i64;
    let mut i = 1_i64;
    while i <= total_segments {
        let end = (i + 199).min(total_segments);
        let mut pts = vec![prev];
        for step in i..=end {
            pts.push(Point { x_nm: (8 + step) * MM, y_nm: 5 * MM });
        }
        prev = *pts.last().unwrap();
        apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": pts}));
        i = end + 1;
    }
    route(&mut s, 25, &[(8 * MM, 15 * MM), (20 * MM, 15 * MM)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 10)]);

    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let uncanceled = AtomicBool::new(false);
    let req = resolve_request(&source.snapshot, view, &query, &json!({"nets": [net_target(&s, 0), net_target(&s, 1)]}), &uncanceled).unwrap();

    let canceled = AtomicBool::new(false);
    let (res, stats) = drc::parallel::net_violations_excluding_scan_observed(
        view,
        query.geometry(),
        query.authority().class_rules(),
        &source.effective.parallel_runs,
        req.nets[0],
        req.nets[1],
        &canceled,
        |stats| {
            if stats.piece_scans == 1 {
                canceled.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(res.unwrap_err(), drc::parallel::AnalysisCanceled);
    assert!(
        stats.piece_scans <= drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH + 1,
        "expected initial board scan to stop within one batch ({} + 1), got {} piece scans",
        drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH,
        stats.piece_scans
    );
    assert!(stats.cancel_checks >= 2, "expected cancellation check after initial scan batch, got {}", stats.cancel_checks);
}

/// When `move_net` is omitted on a pair where the first net has 32 unresolvable alternating-width
/// candidates and the second net has a movable straight run, interleaving movers verifies the
/// second net instead of letting the first net exhaust `MAX_VERIFY_TRIALS`.
#[test]
fn omitting_move_net_interleaves_movers_when_first_net_hits_trial_cap() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    let pad = left_pad(&s, 5);
    let mut prev = Point { x_nm: 8 * MM, y_nm: 14_800_000 };
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [pad, Point { x_nm: 8 * MM, y_nm: 5 * MM }, prev]}));
    for i in 0..40_i64 {
        let next = Point { x_nm: (9 + i) * MM, y_nm: 14_800_000 };
        let w = if i % 2 == 0 { WIDTH } else { WIDTH + 2_000 };
        apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": w, "points": [prev, next]}));
        prev = next;
    }
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 10), limit([None, None], "same", 300, 50)]);
    assert!(!parallel_findings(&s).is_empty());

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    let out = propose(&mut s, json!({"nets": [net0, net1], "dry_run": false})).expect("interleaved mover search should find net 1 proposal");
    let proposal = &out["propose_parallel_run_fix"]["proposal"];
    assert_eq!(proposal["after"]["passes"], json!(true));
    assert_eq!(proposal["tracks"].as_array().unwrap().len(), 1, "expected single 40 mm track on second net to move: {proposal:#}");
    assert!(parallel_findings(&s).is_empty(), "expected parallel-run DRC to pass after moving net 1");
}

/// `CopperEditJob::step(7)` advances parallel-run planning incrementally within the step budget,
/// allowing a host to cancel between calls, and stepping to completion with a small budget
/// produces a passing fix.
#[test]
fn copper_edit_job_steps_parallel_fix_within_budget_and_cancels_between_steps() {
    let mut s = fixture(2);
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    assert_eq!(parallel_findings(&s).len(), 1);

    let rev_before = s.revision();
    let params = json!({"nets": [net_target(&s, 0), net_target(&s, 1)], "dry_run": false, "expected_revision": rev_before});

    // Small budget must yield control before completing the planner, allowing cancellation between steps.
    let mut canceled_job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    assert!(!canceled_job.step(7), "step(7) must yield before finishing proposal planning");
    assert!(!canceled_job.step(7), "second step(7) should still be planning or preparing");
    canceled_job.cancellation().store(true, Ordering::Release);
    assert!(canceled_job.step(7), "canceled job must finish on next step");
    assert!(canceled_job.take_result().unwrap().is_none());
    assert_eq!(s.revision(), rev_before);
    assert_eq!(parallel_findings(&s).len(), 1);

    // Stepping to completion with budget=7 must take multiple steps and apply the passing fix.
    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    let mut steps = 0usize;
    while !job.step(7) {
        steps += 1;
        assert!(steps < 50_000, "bounded stepping did not converge");
    }
    assert!(steps >= 5, "expected multiple bounded steps for geometry + planning + verification, got {steps}");
    let prepared = job.take_result().unwrap().expect("expected prepared parallel-run edit");
    let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    let report = report.expect("expected parallel-run proposal report");
    assert_eq!(report["propose_parallel_run_fix"]["proposal"]["after"]["passes"], json!(true));
    assert!(parallel_findings(&s).is_empty(), "expected DRC to pass after budgeted apply");
}

/// Repeated `CopperEditJob::step(1)` must converge cleanly on the three-net fixture without
/// stalling on third-net candidate admission (regression test for budget=1 progress).
#[test]
fn step_one_converges_on_three_net_fixture() {
    let mut s = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1)]);
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    route_via_x(&mut s, 1, 9 * MM, &[(9 * MM, 14_320_000), (48 * MM, 14_320_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    assert_eq!(parallel_findings(&s).len(), 1);

    let params = json!({"nets": [net_target(&s, 0), net_target(&s, 1)], "dry_run": false, "expected_revision": s.revision()});
    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 50_000, "budget=1 stepping stalled on three-net fixture");
    }
    let prepared = job.take_result().unwrap().expect("expected prepared parallel-run edit");
    let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    let report = report.expect("expected parallel-run proposal report");
    assert_eq!(report["propose_parallel_run_fix"]["proposal"]["after"]["passes"], json!(true));
    assert!(parallel_findings(&s).is_empty(), "expected DRC to pass after budget=1 apply");
}

/// Production `CopperEditJob::step(usize::MAX)` must still enforce `PAIR_ANALYSIS_CANCEL_BATCH`
/// per step so a host can cancel during track collection on a dense board without scanning all
/// tracks first.
#[test]
fn production_job_step_unbounded_budget_cancels_within_batch() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    let pad = left_pad(&s, 5);
    let mut prev = Point { x_nm: 8 * MM, y_nm: 5 * MM };
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [pad, prev]}));
    let total_segments = (drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH * 3 + 100) as i64;
    let mut i = 1_i64;
    while i <= total_segments {
        let end = (i + 199).min(total_segments);
        let mut pts = vec![prev];
        for step in i..=end {
            pts.push(Point { x_nm: (8 + step) * MM, y_nm: 5 * MM });
        }
        prev = *pts.last().unwrap();
        apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": pts}));
        i = end + 1;
    }
    route(&mut s, 25, &[(8 * MM, 15 * MM), (20 * MM, 15 * MM)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 10)]);

    let rev_before = s.revision();
    let params = json!({"nets": [net_target(&s, 0), net_target(&s, 1)], "dry_run": false, "expected_revision": rev_before});
    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    let collected = |job: &preparation::CopperEditJob| match &job.parallel_fix_planner()?.state {
        PlannerState::AnalyzeSourcePair { stepper, .. } => stepper.collected_tracks(),
        _ => None,
    };
    // Enter collection with a small budget so this works independently of the cap under test.
    let mut steps = 0;
    let before = loop {
        assert!(!job.step(7), "job finished before track collection");
        if let Some(count) = collected(&job) {
            break count;
        }
        steps += 1;
        assert!(steps < 50_000, "job did not reach track collection");
    };
    assert!(!job.step(usize::MAX));
    let after = collected(&job).expect("one batch must leave more tracks to collect");
    assert!(after > before && after - before <= drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH, "scanned {before} -> {after}");
    job.cancellation().store(true, Ordering::Release);
    assert!(job.step(usize::MAX), "canceled job must stop immediately on next step");
    assert!(job.take_result().unwrap().is_none());
    assert_eq!(s.revision(), rev_before);
}

/// On a dense single-layer board, `NetViolationsStepper` must charge spatial index building
/// incrementally so no single `step(budget)` call exceeds `budget` units of index or scan work.
#[test]
fn dense_single_layer_index_work_bounded_per_step() {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    let pad = left_pad(&s, 5);
    let mut prev = Point { x_nm: 8 * MM, y_nm: 5 * MM };
    apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": [pad, prev]}));
    let total_segments = 600_i64;
    let mut i = 1_i64;
    while i <= total_segments {
        let end = (i + 199).min(total_segments);
        let mut pts = vec![prev];
        for step in i..=end {
            pts.push(Point { x_nm: (8 + step) * MM, y_nm: 5 * MM });
        }
        prev = *pts.last().unwrap();
        apply(&mut s, ADD_TRACKS, json!({"layer": front, "width_nm": WIDTH, "points": pts}));
        i = end + 1;
    }
    route(&mut s, 25, &[(8 * MM, 15 * MM), (20 * MM, 15 * MM)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 10)]);

    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let uncanceled = AtomicBool::new(false);
    let req = resolve_request(&source.snapshot, view, &query, &json!({"nets": [net_target(&s, 0), net_target(&s, 1)]}), &uncanceled).unwrap();

    let budget = 7usize;
    let mut stepper = drc::parallel::NetViolationsStepper::new(req.nets[0], req.nets[1]);
    let mut total_index_work = 0usize;
    let mut calls = 0usize;
    loop {
        let (done, stats) = stepper.step_with_stats(view, query.geometry(), query.authority().class_rules(), &source.effective.parallel_runs, budget);
        calls += 1;
        assert!(stats.piece_scans <= budget, "piece_scans {} exceeded budget {budget}", stats.piece_scans);
        assert!(stats.index_work <= budget, "index_work {} exceeded budget {budget}", stats.index_work);
        assert!(stats.piece_scans + stats.index_work <= budget, "combined scan+index work exceeded budget {budget}");
        total_index_work += stats.index_work;
        if done.is_some() {
            break;
        }
        assert!(calls < 50_000, "dense single-layer stepper did not converge");
    }
    assert!(total_index_work >= 600, "expected incremental BVH index work across 600+ pieces, got {total_index_work}");
}

/// When side A exhausts the narrower gap band while side B still has a passing candidate at that
/// narrower band, the planner must finish the narrower band across all movers before advancing A
/// to a wider band.
#[test]
fn global_band_order_prefers_narrower_band_on_second_mover() {
    let mut s = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 45)]);
    let front = copper_layers(&s)[0];
    let back = copper_layers(&s)[1];
    // Net 0: one 40 mm straight track along y = 14.80 mm (copper 14.675..14.925 mm).
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    // Net 1: two unequal-width collinear segments along y = 15.20 mm (copper 15.075..15.325 mm,
    // 0.15 mm gap from net 0):
    // B1 (21 mm, x = 8..29 mm, tried first) is blocked on its outward side (+y),
    // B2 (19 mm, x = 29..48 mm, tried second) is free on its outward side at the 200 um band.
    let pad1 = left_pad(&s, 25);
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer": front, "width_nm": WIDTH, "points": [pad1, Point { x_nm: 8 * MM, y_nm: 25 * MM }, Point { x_nm: 8 * MM, y_nm: 15_200_000 }, Point { x_nm: 29 * MM, y_nm: 15_200_000 }]}),
    );
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer": front, "width_nm": WIDTH + 2_000, "points": [Point { x_nm: 29 * MM, y_nm: 15_200_000 }, Point { x_nm: 48 * MM, y_nm: 15_200_000 }]}),
    );
    // Net 2: front blocker along B1's outward side (y = 15.46 mm, width 50 um -> top edge 15.435 mm)
    // so B1 is clear at rest (110 um) but blocked at 200 um (60 um < 100 um), plus two small vias at
    // y = 14.52 mm (x = 20 mm and 36 mm, diameter 100 um -> y = 14.47..14.57 mm) fed on the back
    // layer: net 0 is clear at rest (105 um), blocked at 200 um (55 um < 100 um), and clears at
    // 750 um (y = 14.20 mm, bottom edge 14.325 mm -> 145 um).
    let pad2 = left_pad(&s, 45);
    let via_pad = Point { x_nm: 10 * MM, y_nm: 45 * MM };
    let via_a = Point { x_nm: 20 * MM, y_nm: 14_520_000 };
    let via_b = Point { x_nm: 36 * MM, y_nm: 14_520_000 };
    apply(
        &mut s,
        ADD_TRACKS,
        json!({"layer": front, "width_nm": 50_000, "points": [pad2, via_pad, Point { x_nm: 10 * MM, y_nm: 15_460_000 }, Point { x_nm: 26 * MM, y_nm: 15_460_000 }]}),
    );
    apply(&mut s, ADD_VIA, json!({"at": via_pad, "via_diameter_nm": 400_000, "via_drill_nm": 200_000}));
    apply(&mut s, ADD_TRACKS, json!({"layer": back, "width_nm": 100_000, "points": [via_pad, Point { x_nm: 20 * MM, y_nm: 45 * MM }, via_a, via_b]}));
    apply(&mut s, ADD_VIA, json!({"at": via_a, "via_diameter_nm": 100_000, "via_drill_nm": 50_000}));
    apply(&mut s, ADD_VIA, json!({"at": via_b, "via_diameter_nm": 100_000, "via_drill_nm": 50_000}));

    // Two applicable bands: 200 um (limit 25 mm -> violated by 40 mm run) and 750 um (limit 50 mm -> passes).
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 25), limit([None, None], "same", 750, 50)]);
    assert_eq!(parallel_findings(&s).len(), 1);

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    let out = propose(&mut s, json!({"nets": [net0, net1], "dry_run": false})).expect("expected narrower band proposal on second mover");
    let proposal = &out["propose_parallel_run_fix"]["proposal"];
    assert_eq!(proposal["target_gap_nm"], json!(200_000), "must choose narrower 200 um band on net 1 before net 0's 750 um band: {proposal:#}");
    assert_eq!(proposal["after"]["passes"], json!(true));
    assert!(parallel_findings(&s).is_empty());
}

/// On a board with differential pairs, `PairAnalysisStepper` must step through persistent
/// terminal memberships within `budget` and `CopperEditJob` must honor cancellation between steps.
#[test]
fn differential_pair_memberships_step_and_cancel_within_budget() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for symbol in [&symbols[0], &symbols[2]] {
        apply(&mut s, PROMOTE, json!({"anchor": {"symbol": symbol, "terminal": "2"}}));
    }
    let persistent: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    apply(&mut s, CREATE_PAIR, json!({"pair": new_pair_id().unwrap(), "name": "DIFF0", "positive": persistent[0], "negative": persistent[1]}));
    let project_id = s.project().unwrap().id;
    let scope = s.project().unwrap().net_scope();
    let pair_nets = json!([
        ClassTarget::Persistent { project: project_id, scope, net: persistent[0] },
        ClassTarget::Persistent { project: project_id, scope, net: persistent[1] },
    ]);

    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let view = source.snapshot.board_view(source.target).unwrap();
    let query = ClearanceQuery::for_source(source).unwrap();
    let uncanceled = AtomicBool::new(false);
    let req = resolve_request(&source.snapshot, view, &query, &json!({"nets": pair_nets}), &uncanceled).unwrap();

    let mut stepper = drc::parallel::PairAnalysisStepper::new(req.nets);
    let terminals = source.snapshot.persistent_terminal_nets().unwrap().len();
    assert!(terminals >= 2);
    let mut steps = 0usize;
    let mut left = Vec::new();
    let analysis = loop {
        steps += 1;
        let done = stepper.step(view, query.geometry(), query.authority().class_rules(), &source.effective.parallel_runs, 1);
        left.extend(stepper.terminals_left());
        if let Some(done) = done {
            break done;
        }
        assert!(steps < 10_000, "differential-pair stepper did not converge");
    };
    assert!(analysis.is_differential_pair);
    assert_eq!(left, (0..=terminals).rev().collect::<Vec<_>>(), "each budget-1 step must read exactly one persistent terminal");

    // Production job stepped with budget = 1 yields and honors cancellation between steps.
    let rev_before = s.revision();
    let params = json!({"nets": pair_nets, "expected_revision": rev_before});
    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    for _ in 0..5 {
        assert!(!job.step(1), "job should still be stepping at budget 1");
    }
    job.cancellation().store(true, Ordering::Release);
    assert!(job.step(1), "canceled job must finish immediately on next step");
    assert!(job.take_result().unwrap().is_none());
    assert_eq!(s.revision(), rev_before);
}

/// A multi-segment collinear chain must resolve and apply when `CopperEditJob` is stepped one work
/// unit at a time. At 0.18 mm clearance the 0.15 mm starting gap already violates clearance, so the
/// transitions pass only through the contour-by-contour check that they never move closer.
#[test]
fn collinear_chain_steps_within_budget_one_and_passes() {
    for clearance_nm in [100_000, 180_000] {
        collinear_chain_budget_one(clearance_nm);
    }
}

fn collinear_chain_budget_one(clearance_nm: i64) {
    let mut s = fixture(2);
    let front = copper_layers(&s)[0];
    // Net 0: 4-segment collinear chain (4 x 10 mm) along y = 14.80 mm.
    let pad0 = left_pad(&s, 5);
    apply(
        &mut s,
        ADD_TRACKS,
        json!({
            "layer": front,
            "width_nm": WIDTH,
            "points": [
                pad0,
                Point { x_nm: 8 * MM, y_nm: 5 * MM },
                Point { x_nm: 8 * MM, y_nm: 14_800_000 },
                Point { x_nm: 18 * MM, y_nm: 14_800_000 },
                Point { x_nm: 28 * MM, y_nm: 14_800_000 },
                Point { x_nm: 38 * MM, y_nm: 14_800_000 },
                Point { x_nm: 48 * MM, y_nm: 14_800_000 },
            ]
        }),
    );
    // Net 1: 40 mm straight run at y = 15.20 mm (0.15 mm edge gap).
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    set_rules_with_limits(&mut s, clearance_nm, &[limit([None, None], "same", 200, 20)]);
    assert_eq!(parallel_findings(&s).len(), 1);

    let net0 = net_target(&s, 0);
    let net1 = net_target(&s, 1);
    let params = json!({"nets": [net0.clone(), net1], "move_net": net0, "dry_run": false, "expected_revision": s.revision()});
    let mut job = s.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, &params).unwrap();
    let mut steps = 0usize;
    let mut encoded = BTreeSet::new();
    while !job.step(1) {
        steps += 1;
        assert!(steps < 50_000, "collinear chain budget=1 job did not converge");
        if let Some(PlannerState::Search(search)) = job.parallel_fix_planner().map(|planner| &planner.state)
            && let Some(cursor) = &search.cursors[0].active
            && let RunPrepPhase::Ready { ready_jog: Some(ready), .. } = &cursor.phase
        {
            assert_eq!(ready.replace_tracks, ready.report_tracks);
            if !ready.replace_tracks.is_empty() {
                encoded.insert(ready.replace_tracks.len());
            }
        }
    }
    assert_eq!(encoded, BTreeSet::from([1, 2, 3, 4]));
    let prepared = job.take_result().unwrap().expect("expected prepared collinear-chain proposal");
    let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    let report = report.expect("expected parallel-run proposal report");
    let proposal = &report["propose_parallel_run_fix"]["proposal"];
    assert_eq!(proposal["after"]["passes"], json!(true));
    assert_eq!(proposal["tracks"].as_array().unwrap().len(), 4);
    assert!(parallel_findings(&s).is_empty());
}

/// `nets` and `move_net` share one net correspondence. Building it and resolving each target are
/// separate steps at any budget, so cancellation is honored between them.
#[test]
fn net_targets_resolve_one_per_step_and_cancel_after_the_shared_build() {
    let mut s = forty_mm_at_015();
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let (net0, net1) = (net_target(&s, 0), net_target(&s, 1));
    let tracks: Vec<Uuid> = view(&s).tracks().iter().filter(|track| track.start.y_nm == track.end.y_nm).map(|track| track.id).collect();
    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let query = Arc::new(ClearanceQuery::for_source(source).unwrap());
    let uncanceled = AtomicBool::new(false);
    let planner = |params: Value| Planner::new(source.clone(), query.clone(), Arc::new(params));
    // Whether the correspondence is built, how many nets are known and whether `move_net` is still waiting.
    let progress = |planner: &Planner| match &planner.state {
        PlannerState::ResolveRequest(resolver) => match &resolver.phase {
            RequestResolvePhase::ResolveNets(targets) => Some((targets.counterparts.is_some(), targets.nets.len(), targets.move_net.is_some())),
            _ => None,
        },
        _ => None,
    };

    let by_nets = json!({"nets": [net0, net1], "move_net": net1});
    for budget in [1, usize::MAX] {
        let mut job = planner(by_nets.clone());
        if budget == 1 {
            assert!(job.step(budget, &uncanceled).unwrap().is_none());
            assert_eq!(progress(&job), Some((false, 0, true)));
        }
        for expected in [(true, 0, true), (true, 1, true), (true, 2, true)] {
            assert!(job.step(budget, &uncanceled).unwrap().is_none());
            assert_eq!(progress(&job), Some(expected), "budget {budget}");
        }
        assert!(job.step(budget, &uncanceled).unwrap().is_none());
        let PlannerState::AnalyzeSourcePair { req, .. } = &job.state else { panic!("expected resolved nets at budget {budget}") };
        assert_eq!(req.move_side, Some(1));
    }

    // An invalid second ID must not be decoded in the first ID's unit.
    let mut invalid = planner(json!({"tracks": [tracks[0], "not-a-uuid"]}));
    assert!(invalid.step(1, &uncanceled).unwrap().is_none()); // request initialization
    assert!(invalid.step(1, &uncanceled).unwrap().is_none()); // first ID
    assert!(matches!(invalid.step(1, &uncanceled), Err(CommandError::InvalidParams(_))));

    // With `tracks`, only `move_net` still needs the correspondence.
    let mut job = planner(json!({"tracks": tracks, "move_net": net0}));
    assert!(job.step(usize::MAX, &uncanceled).unwrap().is_none());
    assert_eq!(progress(&job), Some((true, 2, true)));
    assert!(job.step(usize::MAX, &uncanceled).unwrap().is_none());
    let PlannerState::AnalyzeSourcePair { req, .. } = &job.state else { panic!("expected resolved tracks") };
    assert!(req.move_side.is_some());

    // Canceling after the build stops before any target is resolved.
    let mut job = planner(by_nets);
    for _ in 0..2 {
        assert!(job.step(1, &uncanceled).unwrap().is_none());
    }
    assert_eq!(progress(&job), Some((true, 0, true)));
    assert!(matches!(job.step(1, &AtomicBool::new(true)), Err(CommandError::Unavailable(ref message)) if message.contains("canceled")));
    assert_eq!(progress(&job), Some((true, 0, true)));
}

/// The board outline is built once per proposal, in a step of its own, however many candidates are
/// checked against it. Net 0 is blocked at both ends, so at least three candidates need the outline.
#[test]
fn board_outline_is_built_once_for_all_candidates_and_ends_its_step() {
    let mut s = fixture_with_pairs(2, &[(55, 5), (55, 25), (55, 1)]);
    route(&mut s, 5, &[(8 * MM, 14_800_000), (48 * MM, 14_800_000)]);
    route(&mut s, 25, &[(8 * MM, 15_200_000), (48 * MM, 15_200_000)]);
    route_via_x(&mut s, 1, 9 * MM, &[(9 * MM, 14_420_000), (48 * MM, 14_420_000)]);
    set_rules_with_limits(&mut s, 100_000, &[limit([None, None], "same", 200, 20)]);
    let params = Arc::new(json!({"nets": [net_target(&s, 0), net_target(&s, 1)]}));
    let target = s.project().unwrap().board_target().unwrap();
    let prep = s.copper_preparation(target).unwrap();
    let source = prep.source();
    let query = Arc::new(ClearanceQuery::for_source(source).unwrap());
    let uncanceled = AtomicBool::new(false);
    // Whether the outline is built, and the progress of the space check in flight.
    let progress = |planner: &Planner| match &planner.state {
        PlannerState::Search(search) => {
            let check = search.cursors.iter().find_map(|cursor| match &cursor.active.as_ref()?.phase {
                RunPrepPhase::Ready { space_check, .. } => space_check.as_ref().map(|check| (check.last_item, check.seg_idx)),
                RunPrepPhase::CollectOthers { .. } => None,
            });
            (search.outline.is_some(), check)
        }
        _ => (false, None),
    };

    for budget in [1, usize::MAX] {
        let mut planner = Planner::new(source.clone(), query.clone(), params.clone());
        drc::take_outline_builds();
        let mut builds = 0;
        let mut candidates = 0;
        let mut steps = 0usize;
        let plan = loop {
            let before = progress(&planner);
            let plan = planner.step(budget, &uncanceled).unwrap();
            let after = progress(&planner);
            let built = drc::take_outline_builds();
            if built > 0 {
                assert_eq!((built, before.0, after), (1, false, (true, Some((None, 0)))), "the build must end its step at budget {budget}");
                // Canceling right after the build stops before the waiting candidate is checked.
                assert!(planner.step(budget, &AtomicBool::new(true)).is_err());
                assert_eq!(progress(&planner), after);
            }
            builds += built;
            candidates += usize::from(before.1.is_none() && after.1.is_some());
            if let Some(plan) = plan {
                break plan;
            }
            steps += 1;
            assert!(steps < 50_000, "planning did not converge at budget {budget}");
        };
        assert_eq!(builds, 1, "budget {budget}");
        if budget == 1 {
            assert!(candidates >= 3, "expected several candidates to share the outline, got {candidates}");
        }
        assert_eq!(plan.report["proposal"]["after"]["passes"], json!(true));
    }
}

/// Walking two member sets one pair at a time visits their whole product once, in order.
#[test]
fn member_pairs_walk_the_whole_product_in_order() {
    let walk = |positive: &[usize], negative: &[usize]| {
        let (positive, negative) = (positive.iter().copied().collect(), negative.iter().copied().collect());
        std::iter::successors(drc::parallel::next_member_pair(&positive, &negative, None), |&last| {
            drc::parallel::next_member_pair(&positive, &negative, Some(last))
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(walk(&[1, 4, 9], &[2, 4]), [(1, 2), (1, 4), (4, 2), (4, 4), (9, 2), (9, 4)]);
    assert!(walk(&[], &[2]).is_empty());
    assert!(walk(&[1], &[]).is_empty());
}

/// The command contract requires at least two track UUIDs for `pcb.propose_parallel_run_fix`
/// without raising `minItems` on other commands that accept a single track.
#[test]
fn tracks_schema_requires_at_least_two_uuids_for_parallel_run_fix_only() {
    let propose_schema = crate::command(PROPOSE_PARALLEL_RUN_FIX).unwrap().to_json();
    assert_eq!(propose_schema["params"]["properties"]["tracks"]["minItems"], json!(2));
    let delete_schema = crate::command(crate::DELETE_TRACKS).unwrap().to_json();
    assert_eq!(delete_schema["params"]["properties"]["tracks"]["minItems"], json!(1));
}
