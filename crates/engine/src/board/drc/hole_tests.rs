//! Optional hole-to-hole and hole-to-copper rules: limits, exclusions, inner layers, parity
//! with the resumable job, and unchanged behaviour and bytes while unset.
use super::*;
use crate::board::movement::MOVE_ITEMS;
use crate::board::{rules::Values, setup::LayerPurpose, track::tests::view};
use crate::persistence::{decode_documents, encode_documents};
use crate::{ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, SET_RULES};
use serde_json::json;

const MM: i64 = 1_000_000;

/// A four-layer board with a closed outline and no footprints.
fn four_layers() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    super::tests::outline(&mut s);
    s
}

/// Copper layers in setup order; inner layers have no side.
fn inner_layer(s: &Session) -> uuid::Uuid {
    view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side.is_none()).unwrap().id
}

/// Add a 0.6 mm via with a 0.3 mm drill and return its UUID.
fn via(s: &mut Session, x_nm: i64, y_nm: i64) -> String {
    s.apply(ADD_VIA, &json!({"at":{"x_nm":x_nm,"y_nm":y_nm},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    view(s).vias().iter().find(|via| via.at == Point { x_nm, y_nm }).unwrap().id.to_string()
}

/// Add one straight 0.2 mm track and return its UUID.
fn track(s: &mut Session, layer: uuid::Uuid, from: (i64, i64), to: (i64, i64)) -> String {
    let before: BTreeSet<_> = view(s).tracks().iter().map(|track| track.id).collect();
    s.apply(
        ADD_TRACKS,
        &json!({"layer":layer,"width_nm":200_000,"points":[{"x_nm":from.0,"y_nm":from.1},{"x_nm":to.0,"y_nm":to.1}],"expected_revision":s.revision()}),
    )
    .unwrap();
    view(s).tracks().iter().find(|track| !before.contains(&track.id)).unwrap().id.to_string()
}

/// Run the synchronous check with request-local rule overrides.
fn check(s: &Session, overrides: serde_json::Value) -> serde_json::Value {
    s.check_design(&overrides).unwrap()
}

/// Findings of one kind from a serialized report.
fn findings<'a>(report: &'a serde_json::Value, kind: &str) -> Vec<&'a serde_json::Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == kind).collect()
}

/// Save complete board defaults, and hole spacing when given, through the shared command.
fn set_rules(s: &mut Session, rules: serde_json::Value, spacing: Option<serde_json::Value>) -> Result<u64, CommandError> {
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut params = json!({"board":board,"expected_revision":s.revision(),"rules":rules});
    if let Some(spacing) = spacing {
        params["hole_spacing"] = spacing;
    }
    s.apply(SET_RULES, &params)
}

use std::collections::BTreeSet;

/// Two vias 0.8 mm apart leave 0.5 mm between drill edges: a 0.6 mm rule flags the pair,
/// whatever their nets, and the exact 0.5 mm limit passes. Joining them with a track (one
/// net) still reports them; the track is the vias' own net, so hole to copper stays quiet.
#[test]
fn hole_to_hole_flags_close_pairs_of_any_net_and_accepts_the_limit() {
    let mut s = four_layers();
    let a = via(&mut s, 10 * MM, 10 * MM);
    let b = via(&mut s, 10 * MM + 800_000, 10 * MM);
    let report = check(&s, json!({"hole_to_hole_nm":600_000}));
    let found = findings(&report, "hole_to_hole");
    assert_eq!(found.len(), 1, "{report:#}");
    let mut items = vec![a.clone(), b.clone()];
    items.sort();
    assert_eq!(found[0]["items"], json!(items));
    assert_eq!(found[0]["message"], "Hole-to-hole distance 0.500 mm is below the 0.600 mm rule");
    assert_eq!(found[0]["at"], json!({"x_nm":10 * MM + 400_000,"y_nm":10 * MM}));
    assert_eq!(report["hole_spacing"], json!({"hole_to_hole_nm":600_000}));
    assert_eq!(report["sources"]["hole_to_hole_nm"]["kind"], "request");
    assert!(findings(&check(&s, json!({"hole_to_hole_nm":500_000})), "hole_to_hole").is_empty());

    let layer = inner_layer(&s);
    track(&mut s, layer, (10 * MM, 10 * MM), (10 * MM + 800_000, 10 * MM));
    let joined = check(&s, json!({"hole_to_hole_nm":600_000,"hole_to_copper_nm":2 * MM}));
    assert_eq!(findings(&joined, "hole_to_hole").len(), 1, "same-net vias are still holes: {joined:#}");
    assert!(findings(&joined, "hole_to_copper").is_empty(), "own lands and same-net copper are excluded: {joined:#}");
}

/// Overlapping drills fail even with a zero limit, and the message still states both values.
#[test]
fn overlapping_holes_violate_at_a_zero_limit() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 200_000, 10 * MM);
    let report = check(&s, json!({"hole_to_hole_nm":0}));
    let found = findings(&report, "hole_to_hole");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["message"], "Drilled holes overlap or touch; distance 0.000 mm is below the 0.000 mm rule");
}

/// An inner-layer track 0.35 mm from a via drill passes the 0.2 mm copper clearance to the via
/// land but fails a 0.4 mm hole-to-copper rule; 0.35 mm passes. A track joined to the via on
/// the same inner layer is the via's own net and is never reported.
#[test]
fn hole_to_copper_checks_inner_layers_and_excludes_own_and_same_net_copper() {
    let mut s = four_layers();
    let layer = inner_layer(&s);
    let hole = via(&mut s, 10 * MM, 10 * MM);
    let near = track(&mut s, layer, (8 * MM, 10 * MM + 600_000), (12 * MM, 10 * MM + 600_000));
    track(&mut s, layer, (10 * MM, 10 * MM), (7 * MM, 10 * MM));
    let report = check(&s, json!({"hole_to_copper_nm":400_000}));
    assert!(findings(&report, "clearance").is_empty(), "{report:#}");
    let found = findings(&report, "hole_to_copper");
    assert_eq!(found.len(), 1, "{report:#}");
    let mut items = vec![hole, near];
    items.sort();
    assert_eq!(found[0]["items"], json!(items));
    assert_eq!(found[0]["message"], "Hole-to-copper distance 0.350 mm is below the 0.400 mm rule");
    assert!(findings(&check(&s, json!({"hole_to_copper_nm":350_000})), "hole_to_copper").is_empty());
}

/// Vias between different layers never come near each other's copper, though the copper index returns
/// every object that spans several layers. A through via is still compared with both.
#[test]
fn blind_via_holes_ignore_copper_on_other_layers() {
    let mut s = four_layers();
    let stack: Vec<_> = view(&s).setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    for (x_nm, start, end) in [(10 * MM, stack[0], stack[1]), (10 * MM + 600_000, stack[2], stack[3])] {
        let params = json!({"at":{"x_nm":x_nm,"y_nm":10 * MM},"span":{"start":start,"end":end},
            "via_diameter_nm":500_000,"via_drill_nm":200_000,"expected_revision":s.revision()});
        s.apply(ADD_VIA, &params).unwrap();
    }
    let report = check(&s, json!({"hole_to_copper_nm":400_000}));
    assert!(findings(&report, "hole_to_copper").is_empty(), "{report:#}");
    via(&mut s, 10 * MM, 10 * MM + 650_000);
    let report = check(&s, json!({"hole_to_copper_nm":400_000}));
    assert!(!findings(&report, "hole_to_copper").is_empty(), "{report:#}");
}

/// Plated pad drills are holes too: a header's 1 mm drills at 2.54 mm pitch are 1.54 mm apart,
/// and each drill is 1.19 mm from the other pad's 1.7 mm land on an unconnected net.
#[test]
fn plated_pad_drills_are_checked_by_both_rules() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    super::tests::outline(&mut s);
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    let definition = crate::board::definition::basic_components("header-1x02-254").unwrap();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":10 * MM,"y_nm":10 * MM,"expected_revision":s.revision()})).unwrap();
    let footprint = view(&s).footprints().next().unwrap().id;
    let pads: BTreeSet<_> = ["1", "2"].map(|n| format!("{footprint}:{n}")).into_iter().collect();
    let report = check(&s, json!({"hole_to_hole_nm":1_600_000,"hole_to_copper_nm":1_200_000}));
    let holes = findings(&report, "hole_to_hole");
    assert!(holes.iter().any(|v| v["items"].as_array().unwrap().iter().all(|i| pads.contains(i.as_str().unwrap()))), "{report:#}");
    assert!(holes.iter().all(|v| v["message"].as_str().unwrap().contains("1.540 mm")), "{report:#}");
    let copper = findings(&report, "hole_to_copper");
    assert_eq!(copper.iter().filter(|v| v["message"].as_str().unwrap().contains("1.190 mm")).count(), 2, "{report:#}");
    let relaxed = check(&s, json!({"hole_to_hole_nm":1_540_000,"hole_to_copper_nm":1_190_000}));
    assert!(findings(&relaxed, "hole_to_hole").is_empty() && findings(&relaxed, "hole_to_copper").is_empty(), "{relaxed:#}");
}

/// Unset rules add no findings for separate holes, no report fields or sources, and saved
/// defaults without them keep their exact bytes. Setting and clearing the rules round-trips and
/// restores those bytes, and a later rules edit without `hole_spacing` keeps the saved spacing.
#[test]
fn unset_hole_rules_keep_reports_and_saved_bytes() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 500_000, 10 * MM);
    let report = check(&s, json!({}));
    assert!(report.get("hole_spacing").is_none() && report["sources"].get("hole_to_copper_nm").is_none());
    assert!(findings(&report, "hole_to_hole").is_empty() && findings(&report, "hole_to_copper").is_empty());

    set_rules(&mut s, json!(Values::default()), None).unwrap();
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    assert!(!String::from_utf8_lossy(&plain[&path]).contains("hole_"));
    let revision = s.revision();
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(s.revision(), revision, "an empty spacing on a board without one is no change");
    set_rules(&mut s, json!(Values::default()), Some(json!({"hole_to_hole_nm":250_000,"hole_to_copper_nm":200_000}))).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&saved[&path]).contains("\"hole_spacing\":{\"hole_to_hole_nm\":250000,\"hole_to_copper_nm\":200000}"));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let effective = reopened.board_view(reopened.board_target().unwrap()).unwrap().effective_rules();
    assert_eq!((effective.hole_spacing.hole_to_hole_nm, effective.hole_spacing.hole_to_copper_nm), (Some(250_000), Some(200_000)));
    assert!(matches!(effective.sources["hole_to_hole_nm"], crate::board::rules::Source::Board { .. }));
    let report = check(&s, json!({}));
    assert_eq!(findings(&report, "hole_to_hole").len(), 1, "saved rules apply: {report:#}");
    assert!(s.check_design(&json!({"hole_to_hole_nm":100_000})).is_err(), "a request cannot weaken a saved minimum");

    set_rules(&mut s, json!(Values { clearance_nm: 250_000, ..Values::default() }), None).unwrap();
    assert_eq!(view(&s).effective_rules().hole_spacing.hole_to_hole_nm, Some(250_000), "omitted spacing is kept");
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    for bad in [json!({"hole_to_copper_nm":-1}), json!({"hole_to_copper_nm":null}), json!({"hole_to_copper_nm":"0.2 mm"}), json!({"other_nm":1})] {
        assert!(set_rules(&mut s, json!(Values::default()), Some(bad)).is_err());
    }
    assert!(set_rules(&mut s, json!(null), Some(json!({"hole_to_hole_nm":1}))).is_err(), "spacing needs board defaults");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    let authored = "\"hole_spacing\":{\"hole_to_hole_nm\":250000,\"hole_to_copper_nm\":200000}";
    for spacing in
        ["\"hole_spacing\":{}", "\"hole_spacing\":null", "\"hole_spacing\":{\"hole_to_hole_nm\":-5}", "\"hole_spacing\":{\"hole_to_hole_nm\":null}"]
    {
        let mut documents = saved.clone();
        documents.insert(path.clone(), text.replace(authored, spacing).into_bytes());
        assert!(decode_documents(&documents).is_err(), "{spacing}");
    }
}

/// The resumable job gives the synchronous report for every batch size, with saved and
/// request-local hole rules.
#[test]
fn resumable_hole_findings_match_the_synchronous_check() {
    let mut s = four_layers();
    let layer = inner_layer(&s);
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 800_000, 10 * MM);
    via(&mut s, 12 * MM, 10 * MM);
    track(&mut s, layer, (8 * MM, 10 * MM + 600_000), (14 * MM, 10 * MM + 600_000));
    let board = view(&s).target.board;
    set_rules(&mut s, json!(Values::default()), Some(json!({"hole_to_copper_nm":400_000}))).unwrap();
    for params in [json!({"board":board}), json!({"board":board,"hole_to_hole_nm":1_500_000,"hole_to_copper_nm":500_000})] {
        let expected = s.check_design(&params).unwrap();
        assert!(!findings(&expected, "hole_to_copper").is_empty(), "{expected:#}");
        for budget in [1, 7, 4096] {
            let mut job = s.design_check_job(&params).unwrap();
            let mut steps = 0;
            while !job.step(budget) {
                steps += 1;
                assert!(steps < 100_000);
            }
            assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
        }
    }
}

/// A wide rule window with many copper findings per hole is split inside one hole's candidate
/// measurements and reporting: small budgets take more steps than there are holes and still
/// yield exactly the findings of one large step.
#[test]
fn hole_steps_split_wide_candidate_windows_without_losing_findings() {
    let mut s = four_layers();
    let layer = inner_layer(&s);
    for row in 0..3 {
        for column in 0..4 {
            via(&mut s, 10 * MM + column * MM, 10 * MM + row * MM);
        }
    }
    for row in 0..4 {
        track(&mut s, layer, (9 * MM, 9 * MM + 500_000 + row * MM), (15 * MM, 9 * MM + 500_000 + row * MM));
    }
    for column in 0..5 {
        track(&mut s, layer, (9 * MM + 500_000 + column * MM, 8 * MM), (9 * MM + 500_000 + column * MM, 14 * MM));
    }
    let spacing = crate::board::rules::HoleSpacing { hole_to_hole_nm: Some(20 * MM), hole_to_copper_nm: Some(20 * MM) };
    let run = |budget: usize| {
        let view = view(&s);
        let geometry = crate::board::clearance::BoardGeometry::try_with_arcs(view).unwrap();
        let mut check = holes::HoleCheck::new(view, &geometry, holes::board_holes(view), &spacing);
        let (mut found, mut steps) = (Findings::default(), 1);
        while !check.step(&geometry, budget, &mut found) {
            steps += 1;
            assert!(steps < 100_000);
        }
        (found.listed.into_values().collect::<Vec<_>>(), found.counts, found.total, steps, check.len())
    };
    let (expected, counts, total, one_step, holes) = run(usize::MAX);
    assert_eq!(one_step, 1);
    assert_eq!(counts.get(&Kind::HoleToHole), Some(&(12 * 11 / 2)));
    // Every hole sees the other 11 via lands and the routed copper.
    assert!(counts.get(&Kind::HoleToCopper).is_some_and(|&count| count >= 12 * 12), "{counts:?}");
    for budget in [1, 2, 5, 64] {
        let (listed, split_counts, split_total, steps, _) = run(budget);
        assert!(budget == 64 || steps > holes * 2, "budget={budget} steps={steps}");
        assert_eq!((listed, split_counts, split_total), (expected.clone(), counts.clone(), total), "budget={budget}");
    }
}

/// Dropping a job in the middle of the hole phase publishes nothing and leaves the session
/// unchanged; a later job still matches the synchronous check.
#[test]
fn dropping_a_job_inside_the_hole_phase_cancels_it() {
    let mut s = four_layers();
    let layer = inner_layer(&s);
    for column in 0..6 {
        via(&mut s, 10 * MM + column * MM, 10 * MM);
    }
    track(&mut s, layer, (9 * MM, 10 * MM + 500_000), (16 * MM, 10 * MM + 500_000));
    let board = view(&s).target.board;
    let params = json!({"board":board,"hole_to_hole_nm":10 * MM,"hole_to_copper_nm":10 * MM});
    let (revision, expected) = (s.revision(), s.check_design(&params).unwrap());
    let mut job = s.design_check_job(&params).unwrap();
    let mut steps = 0;
    while !(job.progress().stage == "Hole spacing" && job.progress().completed > 0) {
        assert!(!job.step(1), "the job finished before its hole phase was interrupted");
        steps += 1;
        assert!(steps < 100_000);
    }
    assert!(job.take_report().is_none());
    drop(job);
    assert_eq!(s.revision(), revision);
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(3) {}
    assert_eq!(json!(job.take_report().unwrap()), expected);
}

/// UUIDs of every via centred on one point, in report (text) order.
fn vias_at(s: &Session, x_nm: i64, y_nm: i64) -> Vec<String> {
    let mut ids: Vec<_> = view(s).vias().iter().filter(|via| via.at == Point { x_nm, y_nm }).map(|via| via.id.to_string()).collect();
    ids.sort();
    ids
}

/// Put a second 0.3 mm drill via on a point that already has one. Placing refuses a taken
/// point, so the via is placed 1 mm away and moved there, as an edit or a route can leave it.
fn stack_via(s: &mut Session, x_nm: i64, y_nm: i64) {
    let moved = via(s, x_nm + MM, y_nm);
    let board = view(s).target.board;
    s.apply(MOVE_ITEMS, &json!({"board":board,"items":{"vias":[moved]},"dx_nm":-MM,"dy_nm":0,"expected_revision":s.revision()})).unwrap();
}

/// Without a hole-to-hole rule, drills that overlap or only touch are still reported, against
/// a limit of zero. Any gap passes, and the report gains no rule field or source.
#[test]
fn overlapping_holes_are_reported_without_a_hole_rule() {
    let mut s = four_layers();
    let mut overlapping = vec![via(&mut s, 10 * MM, 10 * MM), via(&mut s, 10 * MM + 50_000, 10 * MM)];
    let mut touching = vec![via(&mut s, 10 * MM, 12 * MM), via(&mut s, 10 * MM + 300_000, 12 * MM)];
    via(&mut s, 10 * MM, 14 * MM);
    via(&mut s, 10 * MM + 301_000, 14 * MM);
    overlapping.sort();
    touching.sort();
    let report = check(&s, json!({}));
    let found = findings(&report, "hole_to_hole");
    assert_eq!(found.len(), 2, "{report:#}");
    let items: BTreeSet<_> = found.iter().map(|v| v["items"].clone()).collect::<Vec<_>>().into_iter().map(|v| v.to_string()).collect();
    assert_eq!(items, [json!(overlapping).to_string(), json!(touching).to_string()].into_iter().collect());
    for finding in found {
        assert_eq!(finding["message"], "Drilled holes overlap or touch", "{report:#}");
        assert_eq!(finding["measure"]["limit"], 0, "{report:#}");
        assert!(finding["measure"]["value"].as_i64().is_some_and(|value| value <= 0), "{report:#}");
    }
    assert!(report.get("hole_spacing").is_none() && report["sources"].get("hole_to_hole_nm").is_none(), "{report:#}");
}

/// Two vias on one point, net and layers are named in the message so one can be removed,
/// with or without a rule. A blind via on a through via's point is not a copy of it and gets
/// the plain overlap message.
#[test]
fn stacked_vias_are_named_so_one_can_be_removed() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    stack_via(&mut s, 10 * MM, 10 * MM);
    let copies = vias_at(&s, 10 * MM, 10 * MM);
    assert_eq!(copies.len(), 2);
    let stack: Vec<_> = view(&s).setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    via(&mut s, 10 * MM, 12 * MM);
    let blind = json!({"at":{"x_nm":11 * MM,"y_nm":12 * MM},"span":{"start":stack[0],"end":stack[1]},
        "via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()});
    s.apply(ADD_VIA, &blind).unwrap();
    let (board, moved) = (view(&s).target.board, vias_at(&s, 11 * MM, 12 * MM));
    s.apply(MOVE_ITEMS, &json!({"board":board,"items":{"vias":moved},"dx_nm":-MM,"dy_nm":0,"expected_revision":s.revision()})).unwrap();
    let mixed = vias_at(&s, 10 * MM, 12 * MM);
    let named = format!("Vias {} and {} are on the same position, net and layers; remove one of them", copies[0], copies[1]);
    for (overrides, overlap) in [
        (json!({}), "Drilled holes overlap or touch"),
        (json!({"hole_to_hole_nm":250_000}), "Drilled holes overlap or touch; distance 0.000 mm is below the 0.250 mm rule"),
    ] {
        let report = check(&s, overrides);
        let found = findings(&report, "hole_to_hole");
        assert_eq!(found.len(), 2, "{report:#}");
        let message = |items: &[String]| found.iter().find(|v| v["items"] == json!(items)).map(|v| v["message"].clone());
        assert_eq!(message(&copies), Some(json!(named)), "{report:#}");
        assert_eq!(message(&mixed), Some(json!(overlap)), "{report:#}");
    }
}

/// Give board-local nets to vias: each entry is a net ID, its name and its vias.
fn assign_local_nets(s: &mut Session, nets: &[(u32, &str, &[String])]) {
    use crate::board::local_nets::{LocalNets, Row};
    let mut project = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let mut rows = Vec::new();
    for &(id, name, vias) in nets {
        rows.push(Row::Net { id, name: name.into() });
        rows.extend(vias.iter().map(|via| Row::Copper { object: via.parse().unwrap(), net: id }));
    }
    board.local_nets = std::sync::Arc::new(LocalNets::from_rows(rows, board).unwrap());
    s.open_snapshot(std::sync::Arc::new(project));
}

/// A via without an assignment can carry a board-local net. Stacked vias on two board-local
/// nets are not copies and keep the plain overlap message; on one board-local net they are named.
#[test]
fn stacked_vias_on_different_board_local_nets_are_not_named_as_copies() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    stack_via(&mut s, 10 * MM, 10 * MM);
    let copies = vias_at(&s, 10 * MM, 10 * MM);
    let message = |s: &Session| findings(&check(s, json!({})), "hole_to_hole")[0]["message"].clone();
    assign_local_nets(&mut s, &[(1, "FIRST", &copies[..1]), (2, "SECOND", &copies[1..])]);
    assert_eq!(message(&s), "Drilled holes overlap or touch");
    assign_local_nets(&mut s, &[(1, "FIRST", &copies[..])]);
    assert_eq!(message(&s), format!("Vias {} and {} are on the same position, net and layers; remove one of them", copies[0], copies[1]));
}

/// Stacked vias that differ in fabrication protection are not interchangeable, so the finding
/// does not advise removing one of them.
#[test]
fn stacked_vias_with_different_protection_are_not_named_as_copies() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    stack_via(&mut s, 10 * MM, 10 * MM);
    let copies = vias_at(&s, 10 * MM, 10 * MM);
    let board = view(&s).target.board;
    s.apply(crate::SET_VIA_PROTECTION, &json!({"board":board,"vias":[copies[0]],"protection":"tented","expected_revision":s.revision()})).unwrap();
    let report = check(&s, json!({}));
    let found = findings(&report, "hole_to_hole");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["message"], "Drilled holes overlap or touch", "{report:#}");
}

/// The removal advice is only for vias that are identical apart from their IDs. A via with a
/// board-local net stacked on a via without one keeps the plain overlap message.
#[test]
fn a_stacked_via_with_a_net_on_one_without_is_not_named_as_a_copy() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    stack_via(&mut s, 10 * MM, 10 * MM);
    let copies = vias_at(&s, 10 * MM, 10 * MM);
    assign_local_nets(&mut s, &[(1, "FIRST", &copies[..1])]);
    let report = check(&s, json!({}));
    assert_eq!(findings(&report, "hole_to_hole")[0]["message"], "Drilled holes overlap or touch", "{report:#}");
}

/// A grouped stitching via stacked on an ungrouped via keeps the plain overlap message, so
/// the group stays removable as a unit. Two vias of one group are copies and are named.
#[test]
fn stacked_vias_in_different_stitch_groups_are_not_named_as_copies() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    stack_via(&mut s, 10 * MM, 10 * MM);
    let (board, copies) = (view(&s).target.board, vias_at(&s, 10 * MM, 10 * MM));
    let group = uuid::Uuid::from_u128(9);
    let message = |s: &Session| findings(&check(s, json!({})), "hole_to_hole")[0]["message"].clone();
    let set = |s: &mut Session, vias: &[String]| {
        let params = json!({"board":board,"vias":vias,"group":group,"expected_revision":s.revision()});
        s.apply(crate::board::stitch::SET_VIA_STITCH_GROUP, &params).unwrap();
    };
    set(&mut s, &copies[..1]);
    assert_eq!(message(&s), "Drilled holes overlap or touch");
    set(&mut s, &copies[1..]);
    assert_eq!(message(&s), format!("Vias {} and {} are on the same position, net and layers; remove one of them", copies[0], copies[1]));
}

/// The resumable job reports rule-free overlaps exactly as the synchronous check does.
#[test]
fn resumable_job_reports_overlapping_holes_without_a_hole_rule() {
    let mut s = four_layers();
    via(&mut s, 10 * MM, 10 * MM);
    stack_via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 50_000, 10 * MM);
    via(&mut s, 12 * MM, 10 * MM);
    let params = json!({"board":view(&s).target.board});
    let expected = s.check_design(&params).unwrap();
    assert_eq!(findings(&expected, "hole_to_hole").len(), 3, "{expected:#}");
    for budget in [1, 7, 4096] {
        let mut job = s.design_check_job(&params).unwrap();
        let mut steps = 0;
        while !job.step(budget) {
            steps += 1;
            assert!(steps < 100_000);
        }
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// Timing diagnostic for the added cost on a saved command-generated fixture. Set
/// `PCB_HOLE_FIXTURE` to an uncompressed fixture JSON and `PCB_HOLE_ITERATIONS` (default 5).
#[test]
#[ignore = "timing diagnostic; run explicitly on a saved fixture"]
#[allow(clippy::unwrap_used, reason = "opt-in diagnostic fails on invalid fixture setup")]
fn hole_rule_cost_on_saved_fixture() {
    use std::io::Write;
    let path = std::env::var("PCB_HOLE_FIXTURE").unwrap();
    let iterations: usize = std::env::var("PCB_HOLE_ITERATIONS").ok().map_or(5, |n| n.parse().unwrap());
    let artifact: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let packed: Vec<u8> = serde_json::from_value(artifact["project"].clone()).unwrap();
    let board = artifact["board"]["board"].clone();
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode_packed(&packed).unwrap().project);
    let holes = view(&s).vias().len() + view(&s).footprints().map(|f| super::holes::footprint_holes(&f).count()).sum::<usize>();
    let cases = [
        ("unset", json!({"board":board})),
        ("hole_to_hole", json!({"board":board,"hole_to_hole_nm":200_000})),
        ("hole_to_copper", json!({"board":board,"hole_to_copper_nm":200_000})),
        ("both", json!({"board":board,"hole_to_hole_nm":200_000,"hole_to_copper_nm":200_000})),
        ("both_1mm", json!({"board":board,"hole_to_hole_nm":1_000_000,"hole_to_copper_nm":1_000_000})),
    ];
    for (name, params) in &cases {
        let mut samples = Vec::new();
        let mut report = serde_json::Value::Null;
        for _ in 0..iterations {
            let started = std::time::Instant::now();
            report = s.check_design(params).unwrap();
            samples.push(started.elapsed().as_secs_f64() * 1000.);
        }
        samples.sort_by(f64::total_cmp);
        writeln!(
            std::io::stderr(),
            "case={name} holes={holes} iterations={iterations} median_ms={:.3} min_ms={:.3} max_ms={:.3} total={} hole_to_hole={} hole_to_copper={} samples_ms={samples:?}",
            samples[samples.len() / 2],
            samples[0],
            samples[samples.len() - 1],
            report["total"],
            report["counts"]["hole_to_hole"],
            report["counts"]["hole_to_copper"],
        )
        .unwrap();
    }
}
