//! Net-class board-edge clearance as zone fill and its DRC apply it: the class rule on the
//! zone's own net, its own net's rule for every other zone, and copper poured before the rule.
use super::tests::{add_closed_curved_drawing, fixture};
use super::*;
use crate::{
    Session,
    board::{
        setup::LayerPurpose,
        track::tests::view,
        zones::{ADD_ZONE, Options},
    },
    net_classes,
    nets::{ClassTarget, SET_CLASSES},
};
use serde_json::json;

/// The class rule of these tests, above the fixture board's 0.3 mm edge rule.
const CLASS_EDGE_NM: i64 = 1_000_000;
/// Fill may stop this much beyond its rule: the numerical reserve and a retried offset.
const SLACK_NM: f64 = 5_000.0;

/// Create a class whose only rule is this board-edge clearance and return its stable ID.
fn edge_class(s: &mut Session, name: &str, edge_clearance_nm: i64) -> Uuid {
    s.apply(net_classes::CREATE, &json!({"name":name,"rules":{"edge_clearance_nm":edge_clearance_nm},"expected_revision":s.revision()})).unwrap();
    s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// Bind the saved net of `zone` to exactly `classes`, as the schematic Rules page does.
fn assign(s: &mut Session, zone: Uuid, classes: &[Uuid]) {
    let project = s.project().unwrap();
    let net = view(s).zones().iter().find(|candidate| candidate.id == zone).unwrap().net;
    let target = json!(ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net });
    s.apply(SET_CLASSES, &json!({"target":target,"classes":classes,"expected_revision":s.revision()})).unwrap();
}

/// Smallest distance from the zone's poured copper to the fixture's rectangular Board Outline,
/// which runs from (-5, -5) mm to (25, 35) mm.
fn edge_gap_nm(fill: &Fill, zone: Uuid) -> f64 {
    fill.zones
        .iter()
        .filter(|filled| filled.id == zone)
        .flat_map(|filled| &filled.islands)
        .map(|island| {
            let [left, top, right, bottom] = island.region.bounds_nm().unwrap();
            (left + 5e6).min(top + 5e6).min(25e6 - right).min(35e6 - bottom)
        })
        .fold(f64::INFINITY, f64::min)
}

/// The copper of `zone` comes as near the board edge as `rule_nm` allows and no nearer.
#[track_caller]
fn assert_edge_gap(fill: &Fill, zone: Uuid, rule_nm: i64) {
    let gap = edge_gap_nm(fill, zone);
    assert!(gap >= rule_nm as f64 && gap < rule_nm as f64 + SLACK_NM, "copper is {gap} nm from the board edge, rule {rule_nm} nm");
}

/// The zone check ran to its end: no finding in the whole result says it was unavailable. A
/// failed check is reported on one zone only, so a test that accepts copper asks this first.
#[track_caller]
fn assert_checked(problems: &[Problem]) {
    assert!(problems.iter().all(|problem| problem.kind != ProblemKind::Unavailable), "{problems:?}");
}

/// Board-edge findings of the zone check for `zone` under `rules`. The check must have run to
/// its end, so a count of zero always means copper that was checked.
#[track_caller]
fn edge_findings(s: &Session, zone: Uuid, rules: super::super::rules::Values) -> usize {
    let v = view(s);
    let problems = diagnostics(v, &BoardGeometry::new(v), rules);
    assert_checked(&problems);
    edge_count(&problems, zone)
}

/// A second zone on a foreign net, above the fixture zone, with these corners in nanometres.
fn add_foreign_zone(s: &mut Session, corners: [[i64; 2]; 4]) -> Uuid {
    let (net, layer) = (view(s).zones()[0].net, view(s).zones()[0].layers[0]);
    let geometry = BoardGeometry::new(view(s));
    let other = obstacles(view(s), &geometry).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(net)).unwrap();
    let target = view(s).net_class_target_for_copper(&other.object.name).unwrap().unwrap();
    let points = corners.map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE,&json!({"target":target,"layer":layer,"points":points,"options":Options{priority:1,connection:Connection::Solid,..Options::default()},"expected_revision":s.revision()})).unwrap();
    view(s).zones().iter().find(|zone| zone.net != net).unwrap().id
}

/// Without a class edge rule the fill keeps the board rule. A class on the zone's net moves the
/// copper itself back to the class rule, and removing the class brings the board rule back.
#[test]
fn class_edge_clearance_moves_the_zone_fill_back_from_the_board_edge() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let board_rule = view(&s).effective_rules().values.edge_clearance_nm;
    assert!(board_rule < CLASS_EDGE_NM);
    assert_edge_gap(&compute(view(&s)).unwrap(), zone, board_rule);

    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, zone, &[class]);
    let v = view(&s);
    let fill = compute(v).unwrap();
    assert!(fill.problems.is_empty(), "{:?}", fill.problems);
    assert_edge_gap(&fill, zone, CLASS_EDGE_NM);
    // Every island, not only the bounds of the pour, lies inside the board moved in by the rule.
    let allowed = board_region(v).unwrap().offset(-CLASS_EDGE_NM).unwrap();
    assert!(!fill.zones[0].islands.is_empty());
    for island in &fill.zones[0].islands {
        assert!(clip(&island.region, &allowed, Operation::Difference).unwrap().is_empty());
    }
    assert_eq!(edge_findings(&s, zone, v.effective_rules().values), 0);

    assign(&mut s, zone, &[]);
    assert_edge_gap(&compute(view(&s)).unwrap(), zone, board_rule);
}

/// The class rule is a minimum: a class value below the board rule leaves the board rule in force.
#[test]
fn class_edge_clearance_below_the_board_rule_keeps_the_board_rule() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let board_rule = view(&s).effective_rules().values.edge_clearance_nm;
    let class = edge_class(&mut s, "Loose", board_rule / 3);
    assign(&mut s, zone, &[class]);
    assert_edge_gap(&compute(view(&s)).unwrap(), zone, board_rule);
    assert_eq!(edge_findings(&s, zone, view(&s).effective_rules().values), 0);
}

/// Two zones on one board each keep their own net's rule: the classed net the class rule, the
/// other net the board rule. DRC at a rule between the two reports only the zone below it.
#[test]
fn mixed_zones_each_keep_their_own_edge_clearance() {
    let mut s = fixture(Connection::Solid, 0);
    let classed = view(&s).zones()[0].id;
    // Reaches the top and right board edges.
    let plain = add_foreign_zone(&mut s, [[8_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 15_000_000], [8_000_000, 15_000_000]]);
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, classed, &[class]);
    let v = view(&s);
    let rules = v.effective_rules().values;
    let fill = compute(v).unwrap();
    assert_edge_gap(&fill, classed, CLASS_EDGE_NM);
    assert_edge_gap(&fill, plain, rules.edge_clearance_nm);
    assert_eq!((edge_findings(&s, classed, rules), edge_findings(&s, plain, rules)), (0, 0));

    let between = super::super::rules::Values { edge_clearance_nm: 600_000, ..rules };
    assert_eq!(edge_findings(&s, classed, between), 0, "the classed zone already keeps 1 mm");
    assert!(edge_findings(&s, plain, between) > 0, "the plain zone was poured at the 0.3 mm board rule");
}

/// Copper poured before the class rule existed is nearer the edge than the rule allows. Checking
/// that fill against the current board reports the zone; the refilled copper passes.
#[test]
fn drc_reports_copper_poured_before_the_class_edge_rule() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let poured = compute(view(&s)).unwrap();
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, zone, &[class]);
    let v = view(&s);
    let (geometry, rules) = (BoardGeometry::new(v), v.effective_rules().values);
    let stale = diagnostics_for_fill(v, &geometry, rules, &poured);
    assert!(stale.iter().any(|problem| problem.zone == zone && problem.kind == ProblemKind::BoardEdge), "{stale:?}");
    let current = diagnostics_for_fill(v, &geometry, rules, &compute(v).unwrap());
    assert_checked(&current);
    assert!(current.iter().all(|problem| problem.kind != ProblemKind::BoardEdge), "{current:?}");
}

/// DRC measures the copper, not the rule it was poured with: an older pour that already keeps
/// the new class rule from every board edge is accepted without a refill.
#[test]
fn drc_accepts_an_older_pour_that_already_keeps_the_class_edge_rule() {
    let mut s = fixture(Connection::Solid, 0);
    // 3 mm inside the top and right board edges, farther than the 1 mm class rule.
    let inner = add_foreign_zone(&mut s, [[8_000_000, -2_000_000], [22_000_000, -2_000_000], [22_000_000, 15_000_000], [8_000_000, 15_000_000]]);
    let poured = compute(view(&s)).unwrap();
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, inner, &[class]);
    let v = view(&s);
    let filled = poured.zones.iter().find(|zone| zone.id == inner).unwrap();
    assert!(!filled.islands.is_empty());
    assert!(filled.edge_clearance_nm < CLASS_EDGE_NM, "poured at the board rule");
    let stale = diagnostics_for_fill(v, &BoardGeometry::new(v), v.effective_rules().values, &poured);
    assert_checked(&stale);
    assert!(stale.iter().all(|problem| problem.zone != inner || problem.kind != ProblemKind::BoardEdge), "{stale:?}");
}

/// Around a circular cut-out the classed zone keeps the class rule from the original arc.
#[test]
fn class_edge_clearance_holds_around_a_curved_cutout() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let zone = view(&s).zones()[0].id;
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, zone, &[class]);
    let v = view(&s);
    let fill = compute(v).unwrap();
    let outline = v.outline_edges();
    assert!(!fill.zones[0].islands.is_empty());
    for island in &fill.zones[0].islands {
        assert!(outline.clears_copper(&island.region, CLASS_EDGE_NM).unwrap());
    }
    assert_eq!(edge_findings(&s, zone, v.effective_rules().values), 0);
}

/// The browser worker pours the same class-rule copper as the native fill and returns the
/// clearance it was poured with.
#[test]
fn worker_fill_keeps_the_class_edge_clearance() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, zone, &[class]);
    let native = compute(view(&s)).unwrap();
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let request = job.worker_request().unwrap();
    let accepted = job.accept_worker_response(&super::worker::execute(&request)).unwrap().unwrap();
    assert_edge_gap(&accepted, zone, CLASS_EDGE_NM);
    let bytes = |fill: &Fill| -> Vec<Vec<u8>> {
        fill.zones.iter().flat_map(|zone| &zone.islands).map(|island| island.region.worker_bytes().unwrap()).collect()
    };
    assert_eq!(bytes(&accepted), bytes(&native));
    let recorded = |fill: &Fill| -> Vec<i64> { fill.zones.iter().map(|zone| zone.edge_clearance_nm).collect() };
    assert_eq!(recorded(&native), vec![CLASS_EDGE_NM; native.zones.len()]);
    assert_eq!(recorded(&accepted), recorded(&native));
}

/// Run a resumable fill step to its end on this thread.
fn finish<T>(work: impl std::future::Future<Output = T>) -> T {
    let mut work = std::pin::pin!(work);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(result) = std::future::Future::poll(work.as_mut(), &mut context) {
            break result;
        }
    }
}

/// The resumable fill that `pcb.stitch_zones` runs when no pour is ready, for the session's board.
fn incremental(s: &Session) -> Arc<Fill> {
    finish(compute_incremental(view(s), &AtomicBool::new(false), false)).unwrap()
}

/// The resumable zone check of `pcb.stitch_zones` for `fill` against the session's board.
fn incremental_check(s: &Session, fill: &Fill) -> Vec<Problem> {
    finish(diagnostics_for_fill_incremental(view(s), fill, &AtomicBool::new(false))).unwrap()
}

/// Board-edge findings for `zone` in a zone check result.
fn edge_count(problems: &[Problem], zone: Uuid) -> usize {
    problems.iter().filter(|problem| problem.zone == zone && problem.kind == ProblemKind::BoardEdge).count()
}

/// Author an open straight Board Outline path at x = 15 mm, y in [10, 14] mm.
fn add_open_outline_path(s: &mut Session) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [Point { x_nm: 15_000_000, y_nm: 10_000_000 }, Point { x_nm: 15_000_000, y_nm: 14_000_000 }];
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":false,"expected_revision":s.revision()})).unwrap();
}

/// A foreign zone 3 mm inside the top and right board edges, farther than the 1 mm class rule.
/// The open path of [`add_open_outline_path`] and the cut-out of [`add_closed_curved_drawing`]
/// both lie on its copper.
fn add_inner_zone(s: &mut Session) -> Uuid {
    add_foreign_zone(s, [[8_000_000, -2_000_000], [22_000_000, -2_000_000], [22_000_000, 15_000_000], [8_000_000, 15_000_000]])
}

/// The resumable fill pours the same copper as the full fill: the classed net keeps its class
/// rule, the other net the board rule, each zone records its own value and the check accepts both.
#[test]
fn incremental_fill_keeps_each_zone_net_class_edge_clearance() {
    let mut s = fixture(Connection::Solid, 0);
    let classed = view(&s).zones()[0].id;
    let plain = add_foreign_zone(&mut s, [[8_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 15_000_000], [8_000_000, 15_000_000]]);
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, classed, &[class]);
    let board_rule = view(&s).effective_rules().values.edge_clearance_nm;
    let fill = incremental(&s);
    assert_edge_gap(&fill, classed, CLASS_EDGE_NM);
    assert_edge_gap(&fill, plain, board_rule);
    let poured = |fill: &Fill| -> BTreeMap<Uuid, (i64, Vec<Vec<u8>>)> {
        let copper = |zone: &ZoneFill| zone.islands.iter().map(|island| island.region.worker_bytes().unwrap()).collect();
        fill.zones.iter().map(|zone| (zone.id, (zone.edge_clearance_nm, copper(zone)))).collect()
    };
    let full = poured(&compute(view(&s)).unwrap());
    assert_eq!((full[&classed].0, full[&plain].0), (CLASS_EDGE_NM, board_rule));
    assert_eq!(poured(&fill), full);
    let problems = incremental_check(&s, &fill);
    assert_checked(&problems);
    assert_eq!((edge_count(&problems, classed), edge_count(&problems, plain)), (0, 0), "{problems:?}");
}

/// Both fills keep the class rule from an open Board Outline path and from a circular cut-out,
/// and both zone checks accept that copper.
#[test]
fn class_edge_clearance_holds_at_open_and_curved_outlines_in_both_fills() {
    for curved in [false, true] {
        let mut s = fixture(Connection::Solid, 0);
        add_open_outline_path(&mut s);
        if curved {
            add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
        }
        let zone = view(&s).zones()[0].id;
        let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
        assign(&mut s, zone, &[class]);
        let v = view(&s);
        let outline = v.outline_edges();
        for (path, fill) in [("full", compute(v).unwrap()), ("incremental", incremental(&s))] {
            assert_eq!(fill.zones[0].edge_clearance_nm, CLASS_EDGE_NM, "curved={curved} {path}");
            assert!(!fill.zones[0].islands.is_empty(), "curved={curved} {path}");
            for island in &fill.zones[0].islands {
                assert!(outline.clears_open_edges(&island.region, CLASS_EDGE_NM).unwrap(), "curved={curved} {path}: open path");
                assert!(!curved || outline.clears_copper(&island.region, CLASS_EDGE_NM).unwrap(), "{path}: curved cut-out");
            }
            let problems = incremental_check(&s, &fill);
            assert_checked(&problems);
            assert_eq!(edge_count(&problems, zone), 0, "curved={curved} {path}: {problems:?}");
        }
        assert_eq!(edge_findings(&s, zone, v.effective_rules().values), 0, "curved={curved}");
    }
}

/// The resumable zone check reports copper poured before the class rule: at a straight board
/// edge, at an open Board Outline path and at a circular cut-out. The refilled copper passes.
#[test]
fn incremental_drc_reports_copper_poured_before_the_class_edge_rule() {
    for outline in ["closed", "open", "curved"] {
        let mut s = fixture(Connection::Solid, 0);
        // The inner zone is far from the closed board edges, so only the added outline is near it.
        let zone = match outline {
            "open" => {
                add_open_outline_path(&mut s);
                add_inner_zone(&mut s)
            }
            "curved" => {
                add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
                add_inner_zone(&mut s)
            }
            _ => view(&s).zones()[0].id,
        };
        let poured = compute(view(&s)).unwrap();
        assert!(poured.zones.iter().any(|filled| filled.id == zone && !filled.islands.is_empty()), "{outline}");
        let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
        assign(&mut s, zone, &[class]);
        let stale = incremental_check(&s, &poured);
        assert_checked(&stale);
        assert!(edge_count(&stale, zone) > 0, "{outline}: {stale:?}");
        let current = incremental_check(&s, &incremental(&s));
        assert_checked(&current);
        assert_eq!(edge_count(&current, zone), 0, "{outline}: {current:?}");
    }
}

/// The resumable zone check measures the copper too: an older pour that already keeps the new
/// class rule from every board edge is accepted without a refill.
#[test]
fn incremental_drc_accepts_an_older_pour_that_already_keeps_the_class_edge_rule() {
    let mut s = fixture(Connection::Solid, 0);
    let inner = add_inner_zone(&mut s);
    let poured = compute(view(&s)).unwrap();
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, inner, &[class]);
    let filled = poured.zones.iter().find(|zone| zone.id == inner).unwrap();
    assert!(!filled.islands.is_empty());
    assert!(filled.edge_clearance_nm < CLASS_EDGE_NM, "poured at the board rule");
    let stale = incremental_check(&s, &poured);
    assert_checked(&stale);
    assert_eq!(edge_count(&stale, inner), 0, "{stale:?}");
}

/// Under a board-edge rule below 1 µm a curved board keeps a 500 nm stock guard. Both fills
/// still pour around a circular cut-out there: the classed zone keeps its class rule from the
/// original arc, the other zone the board rule, and every zone check accepts the copper.
#[test]
fn class_edge_clearance_holds_at_a_curved_cutout_under_a_submicron_board_rule() {
    for board_rule_nm in [0, 999] {
        let mut s = fixture(Connection::Solid, 0);
        add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
        let rules = super::super::rules::Values { edge_clearance_nm: board_rule_nm, ..view(&s).effective_rules().values };
        s.apply(crate::SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
        let classed = view(&s).zones()[0].id;
        let plain = add_inner_zone(&mut s);
        let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
        assign(&mut s, classed, &[class]);
        let v = view(&s);
        let outline = v.outline_edges();
        for (path, fill) in [("full", compute(v).unwrap()), ("incremental", incremental(&s))] {
            for (zone, rule_nm) in [(classed, CLASS_EDGE_NM), (plain, board_rule_nm)] {
                let poured = fill.zones.iter().find(|candidate| candidate.id == zone).unwrap();
                assert_eq!(poured.edge_clearance_nm, rule_nm, "board rule {board_rule_nm} {path}");
                assert!(!poured.islands.is_empty(), "board rule {board_rule_nm} {path}: rule {rule_nm}");
                for island in &poured.islands {
                    // At a zero rule the check keeps 1 nm, as the fill's own check does.
                    assert!(outline.clears_copper(&island.region, rule_nm.max(1)).unwrap(), "board rule {board_rule_nm} {path}: rule {rule_nm}");
                }
            }
            let problems = incremental_check(&s, &fill);
            assert_checked(&problems);
            assert_eq!(edge_count(&problems, classed) + edge_count(&problems, plain), 0, "board rule {board_rule_nm} {path}: {problems:?}");
        }
        assert_eq!((edge_findings(&s, classed, rules), edge_findings(&s, plain, rules)), (0, 0), "board rule {board_rule_nm}");
    }
}

/// A synthetic fabrication profile whose copper-to-edge minimum is `edge_nm`.
fn edge_profile(edge_nm: i64) -> serde_json::Value {
    json!({"format":crate::board::fabrication_profile::CURRENT_FORMAT,"id":Uuid::from_u128(7),"revision":1,"name":"Standard",
        "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},"units":{"length":"nm","ratio":"1"},
        "constraints":{"copper":{"min_copper_spacing_nm":150_000,"min_trace_width_nm":180_000,"copper_to_edge_clearance_nm":edge_nm},
                       "holes":{"min_via_land_diameter_nm":600_000,"min_annular_ring_nm":120_000}}})
}

/// A fabrication profile on one design check raises the board rule for every zone, and each
/// zone is still held to the larger of that rule and its own net's class rule. Copper poured at
/// a smaller board rule is reported, the classed zone that already keeps more is accepted, and
/// a profile above the class rule reports both zones. The direct and the resumable check agree.
#[test]
fn design_check_profile_holds_each_zone_to_the_larger_of_profile_and_class_rule() {
    let mut s = fixture(Connection::Solid, 0);
    let classed = view(&s).zones()[0].id;
    // Reaches the top and right board edges.
    let plain = add_foreign_zone(&mut s, [[8_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 15_000_000], [8_000_000, 15_000_000]]);
    let class = edge_class(&mut s, "Edge", CLASS_EDGE_NM);
    assign(&mut s, classed, &[class]);
    let board = view(&s).target.board;
    let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");
    // Board-edge findings of the classed and the plain zone, with this profile minimum if any.
    let findings = |s: &Session, profile_edge_nm: Option<i64>| {
        let mut params = json!({"board":board});
        if let Some(edge_nm) = profile_edge_nm {
            params["fabrication_profile"] = edge_profile(edge_nm);
        }
        let report = s.check_design(&params).unwrap();
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(7) {}
        assert_eq!(json!(job.take_report().unwrap()), report, "profile {profile_edge_nm:?}");
        let listed = report["violations"].as_array().unwrap();
        assert_eq!(report["total"], listed.len(), "profile {profile_edge_nm:?}: every finding is listed");
        assert!(report["counts"].get("zone_fill_unavailable").is_none(), "profile {profile_edge_nm:?}: {:?}", report["counts"]);
        [classed, plain].map(|zone| listed.iter().filter(|v| v["kind"] == "edge_clearance" && v["items"][0] == json!(zone.to_string())).count())
    };
    assert_eq!(findings(&s, None), [0, 0]);
    assert_eq!(findings(&s, Some(200_000)), [0, 0], "a profile below the 0.3 mm board rule changes nothing");
    let [classed_found, plain_found] = findings(&s, Some(600_000));
    assert_eq!(classed_found, 0, "the classed zone already keeps 1 mm");
    assert!(plain_found > 0, "the plain zone was poured at the 0.3 mm board rule");
    let [classed_found, plain_found] = findings(&s, Some(2_000_000));
    assert!(classed_found > 0 && plain_found > 0, "a profile above the class rule holds both zones to it");
}
