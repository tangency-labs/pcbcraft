use super::*;
use crate::board::setup::LayerPurpose;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, SET_FOOTPRINT_TRANSFORM,
    board::track::tests::{copper_layers, route, routed_fixture, view},
};
use serde_json::json;
use std::collections::BTreeSet;

/// Close a Board Outline rectangle around every fixture footprint, with room to spare.
pub(crate) fn outline(s: &mut Session) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    s.apply(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[p(-5_000_000,-5_000_000),p(25_000_000,-5_000_000),p(25_000_000,35_000_000),p(-5_000_000,35_000_000)],"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
}

fn check(s: &Session) -> Report {
    view(s).check_design(Rules::default())
}

fn count(report: &Report, kind: Kind) -> usize {
    report.counts.get(&kind).copied().unwrap_or(0)
}

/// The two pad centers of a footprint whose pads are on two different accepted nets.
fn two_net_pads(s: &Session) -> (Point, Point) {
    let f = view(s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
    (f.pads[0].center, f.pads[1].center)
}

/// An unrouted board without an outline reports the missing outline and one unconnected item
/// per airwire, and nothing else. Closing an outline clears the outline finding.
#[test]
fn an_unrouted_board_reports_outline_and_unconnected_items() {
    let mut s = routed_fixture();
    let report = check(&s);
    assert_eq!(count(&report, Kind::NoOutline), 1);
    assert_eq!(count(&report, Kind::Unconnected), view(&s).ratsnest().unwrap().lines.len());
    assert_eq!(report.total, 1 + count(&report, Kind::Unconnected), "{report:#?}");
    outline(&mut s);
    let report = check(&s);
    assert_eq!(count(&report, Kind::NoOutline), 0);
    assert_eq!(report.total, count(&report, Kind::Unconnected), "{report:#?}");
}

/// Each unrouted connection names its accepted net: `nets` holds the ratsnest net index, the
/// display name and both endpoint terminals, and the message reads "Unrouted connection on net
/// <name>". The resumable job reports the same findings.
#[test]
fn unconnected_findings_name_their_net() {
    let mut s = routed_fixture();
    outline(&mut s);
    let ratsnest = view(&s).ratsnest().unwrap();
    assert!(!ratsnest.lines.is_empty());
    let project = s.project().unwrap();
    let baseline = project.board.baseline.as_ref().unwrap();
    let report = check(&s);
    for line in &ratsnest.lines {
        let items = vec![
            format!("{}:{}", line.from.footprint, line.from.pad.number.as_str()),
            format!("{}:{}", line.to.footprint, line.to.pad.number.as_str()),
        ];
        let finding = report.violations.iter().find(|v| v.kind == Kind::Unconnected && v.items == items).unwrap();
        let name = baseline.net_name(line.net).unwrap();
        assert!(!name.is_empty() && name != "Unresolved net", "{name}");
        assert_eq!(finding.message, format!("Unrouted connection on net {name}"));
        let mut terminals: Vec<_> = [&line.from, &line.to]
            .iter()
            .map(|end| TerminalKey { component: end.terminal.component, terminal: end.terminal.terminal.clone() })
            .collect();
        terminals.sort();
        terminals.dedup();
        assert_eq!(finding.nets, vec![ShortNet { net: line.net, name: name.clone(), terminals }]);
        let shown = &json!(finding)["nets"][0];
        assert_eq!((shown["net"].as_u64(), shown["name"].as_str()), (Some(line.net as u64), Some(name.as_str())));
    }
    assert_eq!(json!(job_report(&s)), json!(report));
}

/// An older baseline stores neither display names nor authored net names, so the name falls
/// back to the net's lowest terminal ("R1.1"). Each net's name is resolved once per check, and
/// the synchronous and resumable checks agree.
#[test]
fn unconnected_findings_name_legacy_nets_by_their_terminal() {
    let mut s = routed_fixture();
    outline(&mut s);
    let mut legacy = s.snapshot().unwrap().as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut legacy.board);
    let baseline = std::sync::Arc::make_mut(board.baseline.as_mut().unwrap());
    for net in &mut baseline.nets {
        net.display_name = None;
        net.names.clear();
    }
    s.open_snapshot(std::sync::Arc::new(legacy));
    let project = s.project().unwrap();
    let baseline = project.board.baseline.as_ref().unwrap();
    let ratsnest = view(&s).ratsnest().unwrap();
    assert!(!ratsnest.lines.is_empty());
    let report = check(&s);
    for line in &ratsnest.lines {
        let name = baseline.net_name(line.net).unwrap();
        assert!(name.contains('.') && name != "Unresolved net", "terminal fallback, got {name}");
        let finding = report
            .violations
            .iter()
            .find(|v| {
                v.kind == Kind::Unconnected
                    && v.items
                        == [
                            format!("{}:{}", line.from.footprint, line.from.pad.number.as_str()),
                            format!("{}:{}", line.to.footprint, line.to.pad.number.as_str()),
                        ]
            })
            .unwrap();
        assert_eq!(finding.message, format!("Unrouted connection on net {name}"));
        assert_eq!(finding.nets[0].name, name);
    }
    assert_eq!(json!(job_report(&s)), json!(report));
}

/// A thin track through the 0.45 mm gap between two nets' lands is 0.175 mm from each, below a
/// 0.2 mm clearance, so both pairs are reported; a 0.15 mm rule accepts it.
#[test]
fn clearance_between_different_nets_is_measured_edge_to_edge() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let (a, b) = two_net_pads(&s);
    let x = (a.x_nm + b.x_nm) / 2;
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":a.y_nm - 2_000_000},{"x_nm":x,"y_nm":a.y_nm + 2_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    let clearance: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::Clearance).collect();
    assert_eq!(clearance.len(), 2, "{clearance:#?}");
    assert!(clearance.iter().all(|v| v.message.contains("0.175 mm")), "{clearance:#?}");
    let relaxed = view(&s).check_design(Rules { clearance_nm: 150_000, ..Rules::default() });
    assert_eq!(count(&relaxed, Kind::Clearance), 0);
    assert_eq!(count(&report, Kind::TrackWidth), 1, "0.1 mm is below the 0.15 mm minimum");
}

/// A named pad's clearance matches independently of the unnamed track. Sync and resumable
/// execution must agree exactly, including totals and the selected row instances.
#[test]
fn kind_and_exact_net_filter_match_checker_counts() -> Result<(), CommandError> {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let (a, b) = two_net_pads(&s);
    let x = (a.x_nm + b.x_nm) / 2;
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":a.y_nm - 2_000_000},{"x_nm":x,"y_nm":a.y_nm + 2_000_000}],"expected_revision":s.revision()}),
    )?;
    let revision = s.revision();
    let board = view(&s).target;
    let all = s.check_design(&json!({"board":board.board,"kind":"clearance"}))?;
    assert_eq!(all["total"], 2);
    let params = json!({"board":board.board,"kind":"clearance","net":"ACCEPTED"});
    let expected = s.check_design(&params)?;
    assert_eq!(expected["total"], 1);
    assert_eq!(expected["counts"], json!({"clearance":1}));
    let Some(rows) = expected["violations"].as_array() else { panic!("report needs a violations array") };
    assert_eq!(rows.len(), 1);
    assert!(all["violations"].as_array().is_some_and(|all| all.contains(&rows[0])));
    let unmatched = s.check_design(&json!({"board":board.board,"kind":"clearance","net":"accepted"}))?;
    assert_eq!(unmatched["total"], 0);
    let mut job = s.design_check_job(&params)?;
    for _ in 0..2000 {
        if job.step(7) {
            assert_eq!(json!(job.take_report()), expected);
            assert_eq!(s.revision(), revision);
            return Ok(());
        }
    }
    panic!("fixture checker did not finish within the step budget");
}

/// A width row names only a via-free track, but either accepted shorted membership matches.
#[test]
fn exact_net_matches_both_memberships_of_a_via_free_track() {
    use super::short_tests::{Bridge, bridged_split};
    let session = bridged_split(Bridge::Track);
    let board = view(&session);
    assert!(board.vias().is_empty());
    assert_eq!(board.tracks().len(), 1);
    let track = board.tracks()[0].id;
    let revision = session.revision();
    let short = session.check_design(&json!({"kind":"short"})).unwrap();
    let names: BTreeSet<_> = short["violations"][0]["nets"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2, "fixture must have two distinct accepted names");
    let base = json!({"kind":"track_width","min_track_width_nm":300_000});
    let unfiltered = session.execute(CHECK_DESIGN, &base).unwrap();
    let expected = &unfiltered["design_check"];
    assert_eq!(expected["total"], 1);
    assert_eq!(expected["violations"][0]["items"], json!([track]));
    assert!(expected["violations"][0].get("nets").is_none());
    for (name, total) in names.into_iter().map(|name| (name, 1)).chain([("THIS_NET_DOES_NOT_EXIST", 0)]) {
        let mut params = base.clone();
        params["net"] = json!(name);
        let report = session.execute(CHECK_DESIGN, &params).unwrap();
        assert_eq!(report["design_check"]["total"], total);
        if total == 1 {
            assert_eq!(&report["design_check"], expected);
        }
        let mut job = session.design_check_job(&params).unwrap();
        assert!((0..10_000).any(|_| job.step(1)));
        assert_eq!(json!(job.take_report()), report["design_check"]);
    }
    assert_eq!(session.revision(), revision);
}

/// A zone-only unavailable finding uses its active UUID even with no assigned via. Both
/// checker paths reject the wrong case and never rebind a retired UUID to the same text.
#[test]
fn exact_net_matches_unfilled_zone_without_vias() {
    use crate::board::{fill::UNFILL_ZONES, zones::ADD_ZONE};
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let name = "ZoneNet";
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let target = &nets["nets"][0]["anchor"];
    let layer = copper_layers(&s)[0];
    let points = [[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE, &json!({"layer":layer,"target":{"kind":"derived","anchor":target},"points":points,"expected_revision":s.revision()})).unwrap();
    let zone = &view(&s).zones()[0];
    let (id, net) = (zone.id, zone.net);
    assert!(view(&s).vias().is_empty());
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    let check = |s: &Session, params: Value, total: usize| {
        let expected = s.check_design(&params).unwrap();
        assert_eq!(expected["total"], total, "{expected}");
        if total == 1 {
            assert_eq!(expected["violations"][0]["items"], json!([id]));
        }
        for budget in [1, 256] {
            let mut job = s.design_check_job(&params).unwrap();
            assert!(job.browser_zone_request().is_none());
            assert!((0..2000).any(|_| job.step(budget)));
            assert_eq!(json!(job.take_report()), expected);
        }
    };
    let filter = |name| json!({"kind":"zone_fill_unavailable","net":name});
    check(&s, json!({"kind":"zone_fill_unavailable"}), 1);
    check(&s, filter(name), 1);
    check(&s, filter("zonenet"), 0);

    let label = s.project().unwrap().net_labels()[0].id();
    s.apply(crate::net_labels::DELETE, &json!({"id":label,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(view(&s).zone_net_state(net), "retired");
    check(&s, json!({"kind":"zone_fill_unavailable"}), 1);
    check(&s, filter(name), 0);
}

/// Two unrelated nets on separate sheets deliberately share a length-limit local label.
fn duplicate_long_zone_names() -> (Session, String, Vec<(String, Uuid)>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Power.A","expected_revision":s.revision()})).unwrap();
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    let primary = "𐐀".repeat(crate::MAX_NAME);
    for sheet in sheets {
        s.apply(
            crate::net_labels::ADD,
            &json!({"sheet":sheet.id(),"name":primary,"style":"local","x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let nets = nets["nets"].as_array().unwrap();
    assert_eq!(nets.len(), 2);
    let layer = copper_layers(&s)[0];
    let mut names = Vec::new();
    for (index, net) in nets.iter().enumerate() {
        let name = net["name"].as_str().unwrap();
        assert!(name.ends_with(&format!("::{primary}")) && name.chars().count() > crate::MAX_NAME, "{name}");
        let x = index as i64 * 20_000_000;
        let points = [[x, 0], [x + 10_000_000, 0], [x + 10_000_000, 10_000_000], [x, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        s.apply(
            crate::board::zones::ADD_ZONE,
            &json!({"layer":layer,"target":{"kind":"derived","anchor":net["anchor"]},"points":points,"expected_revision":s.revision()}),
        )
        .unwrap();
        let id = view(&s).zones().iter().find(|zone| zone.points == points).unwrap().id;
        names.push((name.to_owned(), id));
    }
    assert_ne!(names[0].0, names[1].0);
    assert_ne!(names[0].1, names[1].1);
    s.execute(crate::board::fill::UNFILL_ZONES, &json!({})).unwrap();
    (s, primary, names)
}

/// Canonical names accepted by the command schema distinguish both long local names.
#[test]
fn qualified_maximum_local_zone_names_select_distinct_rows() {
    let (session, primary, names) = duplicate_long_zone_names();
    let mut params = json!({"kind":"zone_fill_unavailable"});
    assert_eq!(session.execute(CHECK_DESIGN, &params).unwrap()["design_check"]["total"], 2);
    for (name, id) in names.into_iter().map(|(name, id)| (name, Some(id))).chain([(primary, None)]) {
        params["net"] = json!(name);
        let checked = session.execute(CHECK_DESIGN, &params).unwrap();
        let expected = &checked["design_check"];
        assert_eq!(expected["total"], usize::from(id.is_some()));
        if let Some(id) = id {
            assert_eq!(expected["violations"][0]["items"], json!([id]));
        }
        let mut job = session.design_check_job(&params).unwrap();
        assert!((0..1000).any(|_| job.step(1)));
        assert_eq!(&json!(job.take_report()), expected);
    }
}

/// A real cold unfilled zone requires the isolated browser report path, not foreground graph
/// initialization. Different filter requests cannot consume each other's reports.
#[test]
fn browser_exact_net_worker_handles_cold_zones_and_source_authority() {
    use std::sync::Arc;
    let (mut session, _, names) = duplicate_long_zone_names();
    let mut cold = session.project().unwrap().clone();
    cold.named_graph = Arc::default();
    session.open_snapshot(Arc::new(cold));
    session.execute(crate::board::fill::UNFILL_ZONES, &json!({})).unwrap();
    let captured = session.snapshot().unwrap();
    assert!(captured.named_graph.get().is_none());
    let request = |name: &str| {
        let mut job = session.design_check_job(&json!({"kind":"zone_fill_unavailable","net":name})).unwrap();
        assert!(job.browser_isolated_filter());
        assert!(job.browser_zone_request().is_none(), "fill is disabled, but lookup still needs isolation");
        let request = job.browser_filter_request().unwrap();
        let response = worker::execute(request.strip_prefix(worker::REQUEST_PREFIX).unwrap());
        (job, response)
    };
    let (mut first, response) = request(&names[0].0);
    let (mut second, other) = request(&names[1].0);
    assert!(captured.named_graph.get().is_none(), "capture and isolated work must not warm the foreground graph");
    assert!(second.accept_browser_filter(&response).unwrap_err().contains("Foreign"));
    let report = first.accept_browser_filter(&response).unwrap();
    assert_eq!(report.total, 1);
    assert_eq!(report.violations[0].items, [names[0].1.to_string()]);
    assert!(first.accept_browser_filter(&response).is_err(), "the response is consumed once");
    assert!(second.accept_browser_filter(&other).is_err());
    let (mut stale, response) = request(&names[0].0);
    // Explicit repour revokes the worker's derived authority even without an authored edit.
    let revision = session.revision();
    let _refill = session.prepare_zone_refill(&json!({})).unwrap();
    assert!(stale.accept_browser_filter(&response).unwrap_err().contains("Obsolete"));
    assert_eq!(session.revision(), revision);
}

/// The catalog ships the actual filter vocabulary and both command paths share its validation.
#[test]
fn report_filter_contract_matches_runtime_and_snapshot() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let described = crate::command(CHECK_DESIGN).unwrap().to_json();
    let locked: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    assert_eq!(crate::command_api::contract_of(&described), locked["commands"][CHECK_DESIGN]);
    let snapshot = s.snapshot().unwrap();
    let state = s.inspect();
    for (params, accepted) in [
        (json!({"kind":"clearance","net":"N1"}), true),
        (json!({"net":" N1 "}), true),
        (json!({"net":"\u{feff}"}), true),
        (json!({"net":"界".repeat(200)}), true),
        (json!({"kind":"unknown"}), false),
        (json!({"kind":0}), false),
        (json!({"kind":{"clearance":null}}), false),
        (json!({"kind":null}), false),
        (json!({"net":""}), false),
        (json!({"net":" \u{a0}\u{3000}"}), false),
        (json!({"net":"N\u{7f}1"}), false),
        (json!({"net":"N\u{85}1"}), false),
        (json!({"net":"N1\n"}), false),
        (json!({"net":"界".repeat(201)}), true),
        (json!({"net":null}), false),
    ] {
        assert_eq!(s.execute(CHECK_DESIGN, &params).is_ok(), accepted, "sync {params}");
        assert_eq!(s.design_check_job(&params).is_ok(), accepted, "job {params}");
    }
    assert_eq!(s.inspect(), state);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
}

/// Filtering occurs before the row cap, so an earlier kind cannot crowd matching findings out.
#[test]
fn matching_total_includes_rows_beyond_the_report_cap() {
    let mut found = Findings { filter: Filter { kind: Some(Kind::Clearance), ..Filter::default() }, ..Findings::default() };
    for x_nm in 0..=MAX_LISTED as i64 {
        for kind in [Kind::Short, Kind::Clearance] {
            found.push(Violation { kind, message: String::new(), at: Point { x_nm, y_nm: 0 }, items: Vec::new(), nets: Vec::new() });
        }
    }
    let report = found.finish(Rules::default(), BTreeMap::new());
    assert_eq!(report.total, MAX_LISTED + 1);
    assert_eq!(report.violations.len(), MAX_LISTED);
    assert_eq!(report.counts, BTreeMap::from([(Kind::Clearance, MAX_LISTED + 1)]));
    assert!(report.violations.iter().all(|row| row.kind == Kind::Clearance));
}

/// A routed connection between pads of one net is not a clearance finding, and routing it
/// removes its unconnected item.
#[test]
fn routed_same_net_copper_is_clean() {
    let mut s = routed_fixture();
    outline(&mut s);
    let before = count(&check(&s), Kind::Unconnected);
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let front = copper_layers(&s)[0];
    let (a, b) = (line.from.position, line.to.position);
    let y = a.y_nm.max(b.y_nm) + 2_000_000;
    route(&mut s, front, &[a, Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y }, b]).unwrap();
    let report = check(&s);
    assert_eq!(count(&report, Kind::Unconnected), before - 1);
    assert_eq!(count(&report, Kind::Clearance), 0, "{report:#?}");
}

/// Copper outside the outline or within the edge clearance is reported, and a via whose ring
/// is thinner than the minimum is reported.
#[test]
fn outline_edge_and_annular_ring_findings() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[Point { x_nm: 30_000_000, y_nm: 0 }, Point { x_nm: 32_000_000, y_nm: 0 }]).unwrap();
    route(&mut s, front, &[Point { x_nm: 0, y_nm: -4_900_000 }, Point { x_nm: 2_000_000, y_nm: -4_900_000 }]).unwrap();
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":10_000_000,"y_nm":25_000_000},"via_diameter_nm":400_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");
    assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
    assert_eq!(count(&report, Kind::AnnularRing), 1, "{report:#?}");
    let ring = report.violations.iter().find(|v| v.kind == Kind::AnnularRing).unwrap();
    assert_eq!(ring.at, Point { x_nm: 10_000_000, y_nm: 25_000_000 });
}

/// Moving one footprint onto another overlaps their courtyards.
#[test]
fn overlapping_courtyards_are_reported() {
    let mut s = routed_fixture();
    outline(&mut s);
    let (moved, onto) = {
        let footprints: Vec<_> = view(&s).footprints().map(|f| (f.id.clone(), f.position, f.rotation)).collect();
        (footprints[0].clone(), footprints[1].1)
    };
    assert_eq!(count(&check(&s), Kind::CourtyardOverlap), 0);
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":moved.0,"x_nm":onto.x_nm + 300_000,"y_nm":onto.y_nm,"rotation":moved.2,"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    assert_eq!(count(&report, Kind::CourtyardOverlap), 1, "{report:#?}");
}

/// The command edits nothing, returns its report through execute, and validates its rules.
#[test]
fn check_design_command_reports_without_editing() {
    let mut s = routed_fixture();
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let result = s.execute(CHECK_DESIGN, &json!({"clearance_nm":250_000})).unwrap();
    assert_eq!(result["revision"], revision);
    assert_eq!(result["design_check"]["rules"]["clearance_nm"], 250_000);
    assert_eq!(result["design_check"]["counts"]["no_outline"], 1);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert!(s.execute(CHECK_DESIGN, &json!({"clearance_nm":-1})).is_err());
    assert!(s.execute(CHECK_DESIGN, &json!({"board":uuid::Uuid::from_u128(9)})).is_err());
}

/// Add a closed square Board Outline drawing with its lower corner at (`x`, `y`) mm and return
/// the new UUID, even when an existing drawing has the same points.
pub(crate) fn outline_square(s: &mut Session, x_mm: i64, y_mm: i64, side_mm: i64) -> Uuid {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let (x, y, side) = (x_mm * 1_000_000, y_mm * 1_000_000, side_mm * 1_000_000);
    let points = [(x, y), (x + side, y), (x + side, y + side), (x, y + side)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let existing: BTreeSet<_> = view(s).drawings().into_iter().map(|drawing| drawing.id).collect();
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":s.revision()})).unwrap();
    view(s).drawings().into_iter().find(|drawing| !existing.contains(&drawing.id)).unwrap().id
}

/// The routed fixture inside a 40 mm square board with a closed 10 mm square cut-out from
/// (5, 15) mm to (15, 25) mm, clear of every footprint. Returns the cut-out drawing.
fn cut_out_board() -> (Session, Uuid) {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    let cut_out = outline_square(&mut s, 5, 15, 10);
    (s, cut_out)
}

/// Add one front-copper track between two points in millimetres and return its UUID.
fn track_mm(s: &mut Session, from: (f64, f64), to: (f64, f64)) -> String {
    let front = copper_layers(s)[0];
    let at = |(x, y): (f64, f64)| Point { x_nm: (x * 1e6) as i64, y_nm: (y * 1e6) as i64 };
    route(s, front, &[at(from), at(to)]).unwrap();
    view(s).tracks().iter().find(|track| track.start == at(from)).unwrap().id.to_string()
}

/// The outline findings about one copper item.
fn outline_findings<'a>(report: &'a Report, item: &str) -> Vec<&'a Violation> {
    report.violations.iter().filter(|v| matches!(v.kind, Kind::OutsideBoard | Kind::EdgeClearance) && v.items[0] == item).collect()
}

/// A closed contour inside the board outline is a cut-out: copper fully inside it is off the
/// board and the finding names the cut-out drawing, while the same track on solid board is clean.
#[test]
fn copper_inside_a_cut_out_is_outside_the_board() {
    let (mut s, cut_out) = cut_out_board();
    let inside = track_mm(&mut s, (8., 20.), (12., 20.));
    let report = check(&s);
    let found = outline_findings(&report, &inside);
    assert_eq!(found.len(), 1, "{report:#?}");
    assert_eq!(found[0].kind, Kind::OutsideBoard);
    assert_eq!(found[0].message, "Copper lies inside a board cut-out");
    assert_eq!(found[0].items, vec![inside.clone(), cut_out.to_string()]);
    assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");

    let (mut s, _) = cut_out_board();
    let solid = track_mm(&mut s, (8., 30.), (12., 30.));
    let report = check(&s);
    assert!(outline_findings(&report, &solid).is_empty(), "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard) + count(&report, Kind::EdgeClearance), 0, "{report:#?}");
}

/// Copper that starts on the board and ends in the cut-out is off the board, as copper leaving
/// the outer edge is; copper with both ends on the board that crosses the cut-out still crosses
/// the outline; copper beside the cut-out keeps the ordinary edge clearance to it.
#[test]
fn copper_at_a_cut_out_edge_keeps_the_edge_findings() {
    let (mut s, cut_out) = cut_out_board();
    let entering = track_mm(&mut s, (3., 20.), (8., 20.));
    let across = track_mm(&mut s, (3., 24.), (17., 24.));
    let near = track_mm(&mut s, (16., 17.), (16., 23.));
    let report = check(&s);
    let entering = outline_findings(&report, &entering);
    assert_eq!(entering.len(), 1, "{report:#?}");
    assert_eq!((entering[0].kind, entering[0].items[1].as_str()), (Kind::OutsideBoard, cut_out.to_string().as_str()));
    let across = outline_findings(&report, &across);
    assert_eq!(across.len(), 1, "{report:#?}");
    assert_eq!((across[0].kind, across[0].message.as_str()), (Kind::EdgeClearance, "Copper crosses the Board Outline"));
    assert!(outline_findings(&report, &near).is_empty(), "1 mm from the cut-out clears the 0.3 mm rule: {report:#?}");
    let strict = view(&s).check_design(Rules { edge_clearance_nm: 1_000_000, ..Rules::default() });
    let near = outline_findings(&strict, &near);
    assert_eq!(near.len(), 1, "{strict:#?}");
    assert_eq!(near[0].kind, Kind::EdgeClearance);
}

/// Copper that starts inside a cut-out and crosses both the cut-out boundary and the outer
/// outline still names the cut-out drawing, even when the outer outline has a lower UUID.
/// Copper outside every closed contour keeps the existing outer-outline result.
#[test]
fn copper_crossing_cut_out_and_outer_outline_names_cut_out_even_with_lower_outer_uuid() {
    let mut s = routed_fixture();
    let outer_orig = outline_square(&mut s, -5, -5, 40);
    let cut_out_orig = outline_square(&mut s, 5, 15, 10);
    let crossing = track_mm(&mut s, (10., 20.), (-10., 20.));
    let outside = track_mm(&mut s, (-15., 20.), (-12., 20.));

    let outer_id = Uuid::from_u128(1);
    let cut_out_id = Uuid::from_u128(2);
    assert!(outer_id < cut_out_id);
    let mut project = (*s.snapshot().unwrap()).clone();
    for drawing in &mut std::sync::Arc::make_mut(&mut project.board).drawings.as_mut().unwrap().items {
        if drawing.id == outer_orig {
            drawing.id = outer_id;
        } else if drawing.id == cut_out_orig {
            drawing.id = cut_out_id;
        }
    }
    let board_view = project.board_view(project.board_target().unwrap()).unwrap();
    let report = board_view.check_design(Rules::default());
    let found = outline_findings(&report, &crossing);
    assert_eq!(found.len(), 1, "{report:#?}");
    assert_eq!(found[0].kind, Kind::OutsideBoard);
    assert_eq!(found[0].message, "Copper lies inside a board cut-out");
    assert_eq!(found[0].items, vec![crossing, cut_out_id.to_string()]);

    let far = outline_findings(&report, &outside);
    assert_eq!(far.len(), 1, "{report:#?}");
    assert_eq!(far[0].kind, Kind::OutsideBoard);
    assert_eq!(far[0].message, "Copper lies outside the Board Outline");
    assert_eq!(far[0].items, vec![outside]);
    let outline = board_view.outline_edges();
    let far_contour = Contour::capsule(Point { x_nm: -15_000_000, y_nm: 20_000_000 }, Point { x_nm: -12_000_000, y_nm: 20_000_000 }, 125_000.);
    assert_eq!(outline.blocking_edge(&far_contour, true).map(|(id, _, _)| id), Some(outer_id));
}

/// A contour nested inside the cut-out is board again. Copper on that island is legal; copper
/// in the cut-out next to the island is still off the board and names the cut-out, not the
/// nearer island.
#[test]
fn an_island_inside_a_cut_out_is_board_again() {
    let (mut s, cut_out) = cut_out_board();
    let island = outline_square(&mut s, 8, 18, 4);
    let on_island = track_mm(&mut s, (9.5, 20.), (10.5, 20.));
    let beside = track_mm(&mut s, (12.6, 19.), (12.6, 21.));
    let report = check(&s);
    assert!(outline_findings(&report, &on_island).is_empty(), "{report:#?}");
    let beside = outline_findings(&report, &beside);
    assert_eq!(beside.len(), 1, "{report:#?}");
    assert_eq!(beside[0].kind, Kind::OutsideBoard);
    assert_eq!(beside[0].items[1], cut_out.to_string());
    assert_ne!(beside[0].items[1], island.to_string());
}

/// Closed outlines that overlap are one board, not a board with a cut-out: an L-shaped board
/// drawn as two overlapping squares keeps copper in their shared area and in each arm legal.
#[test]
fn overlapping_outlines_form_one_board_without_cut_outs() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, 25, -5, 20);
    let shared = track_mm(&mut s, (28., 10.), (32., 10.));
    let arm = track_mm(&mut s, (38., 2.), (42., 2.));
    let outside = track_mm(&mut s, (38., 25.), (42., 25.));
    let report = check(&s);
    assert!(outline_findings(&report, &shared).is_empty(), "{report:#?}");
    assert!(outline_findings(&report, &arm).is_empty(), "{report:#?}");
    let outside = outline_findings(&report, &outside);
    assert_eq!(outside.len(), 1, "{report:#?}");
    assert_eq!(outside[0].message, "Copper lies outside the Board Outline");
    assert_eq!(outside[0].items.len(), 1);
    assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");
}

/// A Board Outline drawn twice in the same place is still one board: copper on it stays legal,
/// and a contour touching another is not a cut-out either.
#[test]
fn duplicated_or_touching_outlines_make_no_cut_out() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, -5, -5, 40);
    let solid = track_mm(&mut s, (8., 30.), (12., 30.));
    let report = check(&s);
    assert!(outline_findings(&report, &solid).is_empty(), "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");

    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, -5, 15, 10);
    let inside = track_mm(&mut s, (-1., 20.), (1., 20.));
    let report = check(&s);
    assert!(outline_findings(&report, &inside).is_empty(), "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
}

/// A single closed outline keeps its existing wording, and the resumable check reports exactly
/// what the direct check reports for cut-outs and islands at every batch size.
#[test]
fn cut_out_findings_agree_between_direct_and_resumable_checks() {
    let mut s = routed_fixture();
    outline(&mut s);
    let outside = track_mm(&mut s, (30., 0.), (32., 0.));
    let report = check(&s);
    assert_eq!(outline_findings(&report, &outside)[0].message, "Copper lies outside the Board Outline");
    assert_eq!(outline_findings(&report, &outside)[0].items, vec![outside.clone()]);

    let (mut s, _) = cut_out_board();
    outline_square(&mut s, 8, 18, 4);
    for (from, to) in [((6., 20.), (6.5, 20.)), ((9.5, 20.), (10.5, 20.)), ((3., 23.), (17., 23.)), ((30., 30.), (40., 30.))] {
        track_mm(&mut s, from, to);
    }
    let expected = s.check_design(&json!({})).unwrap();
    assert_eq!(expected["counts"]["outside_board"], 2, "{expected:#}");
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// A disjoint cut-out stays off the board even when other Board Outlines overlap each other
/// elsewhere on the board: copper inside the cut-out still reports `outside_board` naming the
/// cut-out drawing, while the overlapping pair is reported explicitly as `ambiguous_outline`.
#[test]
fn cut_out_stays_off_board_when_other_outlines_overlap() {
    let mut s = routed_fixture();
    let outer = outline_square(&mut s, -5, -5, 40);
    let cut_out = outline_square(&mut s, 5, 15, 10);
    let overlap = outline_square(&mut s, 25, -5, 20);
    let inside = track_mm(&mut s, (8., 20.), (12., 20.));
    let shared = track_mm(&mut s, (28., 10.), (32., 10.));

    let report = check(&s);
    let found = outline_findings(&report, &inside);
    assert_eq!(found.len(), 1, "{report:#?}");
    assert_eq!(found[0].kind, Kind::OutsideBoard);
    assert_eq!(found[0].message, "Copper lies inside a board cut-out");
    assert_eq!(found[0].items, vec![inside, cut_out.to_string()]);
    assert!(outline_findings(&report, &shared).is_empty(), "{report:#?}");

    let ambiguous: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::AmbiguousOutline).collect();
    assert_eq!(ambiguous.len(), 1, "{report:#?}");
    let mut expected_ambiguous = vec![outer.to_string(), overlap.to_string()];
    expected_ambiguous.sort();
    assert_eq!(ambiguous[0].items, expected_ambiguous);
    assert!(!ambiguous[0].items.contains(&cut_out.to_string()));

    let expected = s.check_design(&json!({})).unwrap();
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// Meeting closed Board Outlines (overlapping, duplicated or touching) report `ambiguous_outline`
/// naming the exact drawings involved, whereas disjoint nested contours report no ambiguity.
#[test]
fn ambiguous_meeting_outlines_report_ambiguity_with_drawing_ids() {
    let (mut disjoint, _) = cut_out_board();
    outline_square(&mut disjoint, 8, 18, 4);
    assert_eq!(count(&check(&disjoint), Kind::AmbiguousOutline), 0);

    for (x, y, size) in [(25, -5, 20), (-5, -5, 40), (-5, 15, 10)] {
        let mut s = routed_fixture();
        let a = outline_square(&mut s, -5, -5, 40);
        let b = outline_square(&mut s, x, y, size);
        let report = check(&s);
        let ambiguous: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::AmbiguousOutline).collect();
        assert_eq!(ambiguous.len(), 1, "({x},{y},{size}): {report:#?}");
        let mut ids = vec![a.to_string(), b.to_string()];
        ids.sort();
        assert_eq!(ambiguous[0].items, ids, "({x},{y},{size}): {report:#?}");
    }
}

/// The report of the resumable job, stepped in small batches.
fn job_report(s: &Session) -> Report {
    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(7) {}
    job.take_report().unwrap()
}

/// A clearance marker sits in the gap between a track's end and a foreign pad, wherever the
/// track starts, in the synchronous check and the resumable job alike.
#[test]
fn clearance_marker_sits_in_the_gap_wherever_the_track_starts() {
    let mut markers = BTreeSet::new();
    for length in [3_000_000, 5_000_000, 8_000_000] {
        let mut s = routed_fixture();
        let front = copper_layers(&s)[0];
        let lowest = |land: &Land| land.contour().bounds()[3];
        let land = crate::board::track::lands(view(&s))
            .into_iter()
            .filter(|land| land.layers.contains(&front))
            .max_by(|a, b| lowest(a).total_cmp(&lowest(b)))
            .unwrap();
        let [left, _, right, bottom] = land.contour().bounds();
        let x = ((left + right) / 2.).round() as i64;
        // A 0.2 mm track whose round end stops 0.1 mm below the pad.
        let end = bottom.round() as i64 + 200_000;
        s.apply(
            ADD_TRACKS,
            &json!({"layer":front,"width_nm":200_000,"points":[{"x_nm":x,"y_nm":end + length},{"x_nm":x,"y_nm":end}],"expected_revision":s.revision()}),
        )
        .unwrap();
        let expected = Point { x_nm: x, y_nm: ((bottom + (end - 100_000) as f64) / 2.).round() as i64 };
        for report in [check(&s), job_report(&s)] {
            let found: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::Clearance).collect();
            assert_eq!(found.len(), 1, "{found:#?}");
            assert_eq!(found[0].at, expected, "track length {length}: {found:#?}");
            markers.insert((found[0].at.x_nm, found[0].at.y_nm));
        }
    }
    assert_eq!(markers.len(), 1, "{markers:?}");
}

/// Copper leaving the board is marked where it is off the board: a track that starts on the
/// board and ends beyond the outline is marked at its outside end, not its on-board midpoint.
#[test]
fn copper_leaving_the_board_is_marked_off_the_board() {
    let mut s = routed_fixture();
    outline(&mut s);
    let leaving = track_mm(&mut s, (20., 30.), (28., 30.));
    for report in [check(&s), job_report(&s)] {
        let found = outline_findings(&report, &leaving);
        assert_eq!(found.len(), 1, "{report:#?}");
        assert_eq!(found[0].kind, Kind::OutsideBoard);
        assert_eq!(found[0].at, Point { x_nm: 28_000_000, y_nm: 30_000_000 });
    }
}

/// An edge clearance marker sits between the copper and the edge it is too close to: a 0.2 mm
/// track running towards the bottom edge and stopping 0.1 mm short of it is marked 0.05 mm from
/// the edge. Copper crossing a cut-out is marked where it crosses the cut-out's edge.
#[test]
fn edge_clearance_marker_sits_between_copper_and_edge() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":200_000,"points":[{"x_nm":10_000_000,"y_nm":25_000_000},{"x_nm":10_000_000,"y_nm":34_800_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let near = view(&s).tracks().iter().find(|track| track.end.y_nm == 34_800_000).unwrap().id.to_string();
    for report in [check(&s), job_report(&s)] {
        let found = outline_findings(&report, &near);
        assert_eq!(found.len(), 1, "{report:#?}");
        assert_eq!(found[0].kind, Kind::EdgeClearance);
        assert_eq!(found[0].at, Point { x_nm: 10_000_000, y_nm: 34_950_000 });
    }

    let (mut s, _) = cut_out_board();
    let across = track_mm(&mut s, (3., 24.), (17., 24.));
    for report in [check(&s), job_report(&s)] {
        let found = outline_findings(&report, &across);
        assert_eq!(found.len(), 1, "{report:#?}");
        assert_eq!(found[0].kind, Kind::EdgeClearance);
        let at = found[0].at;
        assert!(at.y_nm == 24_000_000 && [5_000_000, 15_000_000].contains(&at.x_nm), "marker on the crossed cut-out edge: {at:?}");
    }
}

/// Copper whose edge clearance is broken because it reaches past a board edge it runs along is
/// marked inside the copper that lies beyond that edge: a 0.2 mm track whose centreline runs
/// 0.05 mm inside the bottom edge reaches 0.05 mm past it, and is marked halfway into that part.
#[test]
fn copper_reaching_past_an_edge_is_marked_in_the_part_beyond_it() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":200_000,"points":[{"x_nm":0,"y_nm":34_950_000},{"x_nm":10_000_000,"y_nm":34_950_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let along = view(&s).tracks().iter().find(|track| track.start.y_nm == 34_950_000).unwrap().id.to_string();
    for report in [check(&s), job_report(&s)] {
        let found = outline_findings(&report, &along);
        assert_eq!(found.len(), 1, "{report:#?}");
        assert_eq!((found[0].kind, found[0].message.as_str()), (Kind::EdgeClearance, "Copper crosses the Board Outline"));
        let at = found[0].at;
        assert!((0..=10_000_000).contains(&at.x_nm) && at.y_nm == 35_025_000, "between the edge (35.000) and the copper side (35.050): {at:?}");
    }
}

/// Copper that starts exactly on the Board Outline and leaves the board is marked at copper that
/// is strictly outside, not at the boundary point where it starts.
#[test]
fn copper_starting_on_the_outline_is_marked_off_the_board() {
    let mut s = routed_fixture();
    outline(&mut s);
    let leaving = track_mm(&mut s, (25., 30.), (28., 30.));
    for report in [check(&s), job_report(&s)] {
        let found = outline_findings(&report, &leaving);
        assert_eq!(found.len(), 1, "{report:#?}");
        assert_eq!((found[0].kind, found[0].message.as_str()), (Kind::OutsideBoard, "Copper lies outside the Board Outline"));
        assert_eq!(found[0].at, Point { x_nm: 28_000_000, y_nm: 30_000_000 });
    }
}
