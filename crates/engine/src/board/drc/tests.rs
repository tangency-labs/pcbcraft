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

/// The findings that name at least one board item, leaving out board-wide findings that name
/// none (such as connections that could not be checked on a board without accepted connectivity).
fn item_findings(report: &Report) -> Vec<&Violation> {
    report.violations.iter().filter(|violation| !violation.items.is_empty()).collect()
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
        assert_eq!(finding.nets, vec![ShortNet { net: line.net, name: name.clone(), terminals, pads: Vec::new(), network: None }]);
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

/// Hatch lines narrower than the minimum track width, as import or a later rule change can
/// leave them, are a track width finding on the zone; lines at the minimum pass.
#[test]
fn hatch_lines_below_the_minimum_track_width_are_reported() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let hatch = crate::board::zones::Hatch { line_width_nm: 200_000, gap_nm: 500_000, angle_mdeg: 0 };
    let options = crate::board::zones::Options { hatch: Some(hatch), ..Default::default() };
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({"layer":front,"target":target,"points":[p(0,0),p(5_000_000,0),p(5_000_000,5_000_000),p(0,5_000_000)],"options":options,"expected_revision":s.revision()}),
    )
    .unwrap();
    let zone = view(&s).zones()[0].id.to_string();
    let on_zone = |report: &Report| report.violations.iter().filter(|v| v.kind == Kind::TrackWidth && v.items == [zone.clone()]).count();
    assert_eq!(on_zone(&check(&s)), 0, "0.2 mm meets the 0.15 mm minimum");
    let strict = view(&s).check_design(Rules { min_track_width_nm: 250_000, ..Rules::default() });
    assert_eq!(on_zone(&strict), 1);
    assert!(strict.violations.iter().any(|v| v.message.starts_with("Hatch lines are 0.200 mm wide")), "{:#?}", strict.violations);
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

/// Two tracks between pairs of pads produce two matching and two other clearances,
/// alongside width and unrouted findings. Both checker paths partition the same two rows.
#[test]
fn filtered_clearance_pages_match_across_reruns() {
    let mut s = routed_fixture();
    let label = s.project().unwrap().net_labels()[0].clone();
    s.apply(
        crate::net_labels::SET,
        &json!({"id":label.object_id(),"name":"N1","style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
    super::short_tests::accept_update(&mut s);
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let centers: Vec<_> = view(&s)
        .footprints()
        .filter(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net)
        .map(|f| ((f.pads[0].center.x_nm + f.pads[1].center.x_nm) / 2, f.pads[0].center.y_nm))
        .collect();
    assert_eq!(centers.len(), 2);
    for (x, y) in centers {
        s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":y - 2_000_000},{"x_nm":x,"y_nm":y + 2_000_000}],"expected_revision":s.revision()})).unwrap();
    }
    let run = |params: Value| {
        let report = s.check_design(&params).unwrap();
        let mut job = s.design_check_job(&params).unwrap();
        assert!((0..100_000).any(|_| job.step(3)));
        assert!(job.completed_source().is_none(), "a filtered total cannot certify a fabrication run");
        assert_eq!(json!(job.take_report()), report);
        report
    };
    assert_eq!(run(json!({"kinds":["clearance"]}))["total"], 4);
    let filter = json!({"severities":["error"],"kinds":["clearance"],"nets":["N1"]});
    let all = run(filter.clone());
    super::finding_tests::validate_report(&all);
    assert_eq!(all["filter"], filter);
    assert_eq!(all["violations"][0]["rule_id"], "clearance_nm");
    assert_eq!(all["violations"][0]["rule_source"], "sources");
    let whole = s.check_design(&json!({})).unwrap();
    assert_eq!(all["overall"]["total"], whole["total"]);
    assert_eq!(all["overall"]["counts"], whole["counts"]);
    assert_eq!(all["overall"]["passed"], false);
    let hidden = run(json!({"severities":["warning"],"kinds":["clearance"],"nets":["N1"]}));
    super::finding_tests::validate_report(&hidden);
    assert_eq!(hidden["overall"], all["overall"]);
    assert_eq!(hidden["total"], 0);
    assert!(hidden["next"].is_null());
    assert_eq!(all["counts"], json!({"clearance":2}));
    assert_eq!(all["total"], 2);
    assert_eq!(all["violations"].as_array().unwrap().len(), 2);
    for _ in 0..2 {
        let mut params = filter.clone();
        params["limit"] = json!(1);
        let first = run(params.clone());
        assert_eq!(first["next_offset"], 1);
        params["fingerprint"] = first["fingerprint"].clone();
        params["after"] = first["next"].clone();
        let last = run(params.clone());
        assert_eq!(last["overall"], all["overall"]);
        assert_eq!(last["total"], 2);
        assert_eq!(last["stale"], false);
        assert_eq!(last["offset"], 1);
        assert!(last["next"].is_null());
        assert_eq!(json!([first["violations"][0], last["violations"][0]]), all["violations"]);
        params.as_object_mut().unwrap().remove("after");
        params["offset"] = json!(1);
        assert_eq!(run(params), last);
    }
    let empty = run(json!({"kinds":["clearance"],"nets":["n1"]}));
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["violations"], json!([]));
    assert_eq!(run(json!({"kinds":["clearance","short"],"nets":["missing","N1"]}))["violations"], all["violations"]);
}

/// A version mismatch must require a restart, even with no fingerprint. The bare v1
/// parser must reject new cursors too, rather than treating a digest as an item name.
#[test]
fn design_check_cursor_versions_refuse_cross_engine_continuations() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut s = routed_fixture();
    let mut key = (Kind::Unconnected, 0, 0, vec![String::new()], 7);
    let capacity = MAX_CURSOR_LEN / 4 * 3 - Cursor::payload(&key).unwrap().len();
    for size in [1, capacity, capacity + 1] {
        key.3[0] = "x".repeat(size);
        let row = Violation {
            origin: Origin::Standard,
            kind: key.0,
            message: String::new(),
            at: Point { x_nm: 0, y_nm: 0 },
            items: key.3.clone(),
            clearance: None,
            nets: vec![],
            measure: None,
        };
        let cursor = Cursor::boundary(&key, &row);
        assert_eq!(cursor.compact(), size > capacity);
        let encoded = json!(cursor);
        let text = encoded.as_str().unwrap();
        assert!(text.len() <= MAX_CURSOR_LEN);
        assert_eq!(Cursor::parse(text), Some(cursor));
        let bytes = URL_SAFE_NO_PAD.decode(text).unwrap();
        assert!(serde_json::from_slice::<Key>(&bytes).is_err(), "legacy parser accepted a v2 boundary");
    }
    key.3[0] = "footprint-1:1".to_owned();
    for bytes in [serde_json::to_vec(&key).unwrap(), serde_json::to_vec(&(3, &key)).unwrap()] {
        let params = json!({"after":URL_SAFE_NO_PAD.encode(bytes)});
        assert!(matches!(s.execute(CHECK_DESIGN, &params), Err(CommandError::InvalidParams(_))));
        assert!(matches!(s.design_check_job(&params), Err(CommandError::InvalidParams(_))));
    }
}

/// Identical coordinates and a long common item prefix must not conflate
/// two islands, nor two rows distinguished only by discovery order.
#[test]
fn compact_unconnected_boundaries_restore_item_and_ordinal_ties() {
    let s = routed_fixture();
    let board = view(&s);
    let stream = |page| {
        let mut found = Findings::new(page);
        found.filter.get_or_insert_default().kinds.insert(Kind::Unconnected);
        for (ordinal, suffix) in ["b", "a", "a", "c"].into_iter().enumerate() {
            let mut items: Vec<_> = (0..400).map(|i| Uuid::from_u128(i).to_string()).collect();
            items.push(suffix.into());
            found.push(Violation {
                origin: Origin::Standard,
                kind: Kind::Unconnected,
                message: ordinal.to_string(),
                at: Point { x_nm: 0, y_nm: 0 },
                items,
                clearance: None,
                nets: vec![],
                measure: None,
            });
        }
        found
    };
    let offset_page = stream(Page { offset: 1, ..Page::default() }).finish(board, board.effective_rules(), None);
    assert_eq!(offset_page.tie_index(0), Some(1));
    assert_eq!(offset_page.tie_index(1), Some(0));
    let mut page = Page { limit: 1, ..Page::default() };
    for (offset, expected) in [1, 2, 0, 3].into_iter().enumerate() {
        let mut found = stream(page);
        if offset > 0 {
            assert!(found.listed.is_empty());
            found = stream(found.replay().unwrap());
        }
        let report = found.finish(board, board.effective_rules(), None);
        assert_eq!(report.offset, offset);
        assert_eq!(report.tie_index(0), Some(usize::from(offset == 1)));
        assert_eq!(report.violations[0].message, expected.to_string());
        assert_eq!(report.next.is_none(), offset == 3);
        page = report.next.map_or_else(Page::default, |next| Page::from_params(&json!({"limit":1,"after":next})).unwrap());
    }
}

/// The short's UUIDs alone would overflow the wire limit. The continuation must
/// recover its full key, not compare a digest or truncated prefix against item IDs.
#[test]
fn filtered_large_short_cursor_replays_in_command_and_job() {
    use super::short_tests::{Bridge, bridged_split_with};
    let s = bridged_split_with(Bridge::Track, |s, start| {
        let layer = copper_layers(s)[0];
        for chunk in 0..2 {
            let points: Vec<_> = (0..=200)
                .map(|i| {
                    let step = chunk * 200 + i;
                    Point { x_nm: start.x_nm + (step % 2) * 500_000, y_nm: start.y_nm + step * 500_000 }
                })
                .collect();
            s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":s.revision()})).unwrap();
        }
    });
    let mut params = json!({"kinds":["short","track_width"],"min_track_width_nm":300_000});
    let all = s.check_design(&params).unwrap();
    let rows = all["violations"].as_array().unwrap();
    assert_eq!(rows[0]["kind"], "short");
    assert!(rows[0]["items"].as_array().unwrap().len() >= 400);
    params["limit"] = json!(1);
    let first = s.check_design(&params).unwrap();
    assert!(first["next"].as_str().unwrap().len() <= MAX_CURSOR_LEN);
    params["after"] = first["next"].clone();
    params["limit"] = json!(MAX_LISTED);
    let rest = s.check_design(&params).unwrap();
    assert_eq!(rest["offset"], 1);
    assert_eq!(rest["violations"], json!(&rows[1..]));
    assert!(rest["next"].is_null());
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(4096) {}
    assert_eq!(json!(job.take_report()), rest);
}

/// A width row names only a via-free track, but either accepted shorted membership matches.
#[test]
fn exact_net_matches_both_memberships_of_a_via_free_track() {
    use super::short_tests::{Bridge, bridged_split};
    let mut session = bridged_split(Bridge::Track);
    let board = view(&session);
    assert!(board.vias().is_empty());
    assert_eq!(board.tracks().len(), 1);
    let track = board.tracks()[0].id;
    let revision = session.revision();
    let short = session.check_design(&json!({"kinds":["short"]})).unwrap();
    let names: BTreeSet<_> = short["violations"][0]["nets"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2, "fixture must have two distinct accepted names");
    let base = json!({"kinds":["track_width"],"min_track_width_nm":300_000});
    let unfiltered = session.execute(CHECK_DESIGN, &base).unwrap();
    let expected = &unfiltered["design_check"];
    assert_eq!(expected["total"], 1);
    assert_eq!(expected["violations"][0]["items"], json!([track]));
    assert!(expected["violations"][0].get("nets").is_none());
    for (name, total) in names.into_iter().map(|name| (name, 1)).chain([("THIS_NET_DOES_NOT_EXIST", 0)]) {
        let mut params = base.clone();
        params["nets"] = json!([name]);
        let report = session.execute(CHECK_DESIGN, &params).unwrap();
        assert_eq!(report["design_check"]["total"], total);
        if total == 1 {
            assert_eq!(report["design_check"]["violations"], expected["violations"]);
        }
        let mut job = session.design_check_job(&params).unwrap();
        assert!((0..10_000).any(|_| job.step(1)));
        assert_eq!(json!(job.take_report()), report["design_check"]);
    }
    assert_eq!(session.revision(), revision);
}

/// An explicitly unfilled zone on a board with a single active net.
fn unfilled_zone(name: &str) -> Session {
    use crate::board::{fill::UNFILL_ZONES, zones::ADD_ZONE};
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let target = &nets["nets"][0]["anchor"];
    let layer = copper_layers(&s)[0];
    let points = [[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE, &json!({"layer":layer,"target":{"kind":"derived","anchor":target},"points":points,"expected_revision":s.revision()})).unwrap();
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    s
}

/// Zone checks and width checks run in opposite orders in the two checkers. A mixed
/// filtered page must still resume in either checker, regardless of the job's step budget.
#[test]
fn filtered_mixed_kind_cursors_cross_between_command_and_job() {
    let mut s = unfilled_zone("ZoneNet");
    let layer = copper_layers(&s)[0];
    let points = [20_000_000, 25_000_000].map(|x_nm| Point { x_nm, y_nm: 0 });
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":s.revision()})).unwrap();
    s.execute(crate::board::fill::UNFILL_ZONES, &json!({})).unwrap();
    let job_report = |params: &Value, budget| {
        let mut job = s.design_check_job(params).unwrap();
        assert!((0..2000).any(|_| job.step(budget)));
        json!(job.take_report().unwrap())
    };
    let mut params = json!({"kinds":["zone_fill_unavailable","track_width"],"limit":1});
    let first = s.check_design(&params).unwrap();
    let stepped = job_report(&params, 1);
    assert_eq!(first["violations"][0]["kind"], "zone_fill_unavailable");
    assert!(first["next"].is_string());
    assert_eq!(first, stepped);
    params["after"] = first["next"].clone();
    params["fingerprint"] = first["fingerprint"].clone();
    let last = job_report(&params, 256);
    params["after"] = stepped["next"].clone();
    params["fingerprint"] = stepped["fingerprint"].clone();
    assert_eq!(s.check_design(&params).unwrap(), last);
    assert_eq!(last["stale"], false);
    assert_eq!(last["offset"], 1);
    assert_eq!(last["total"], 2);
    assert_eq!(last["violations"].as_array().unwrap().len(), 1);
    assert_eq!(last["violations"][0]["kind"], "track_width");
    assert!(last["next"].is_null());
}

/// A zone-only unavailable finding uses its active UUID even with no assigned via. Both
/// checker paths reject the wrong case and never rebind a retired UUID to the same text.
#[test]
fn exact_net_matches_unfilled_zone_without_vias() {
    use crate::board::fill::UNFILL_ZONES;
    let name = "ZoneNet";
    let mut s = unfilled_zone(name);
    let zone = &view(&s).zones()[0];
    let (id, net) = (zone.id, zone.net);
    assert!(view(&s).vias().is_empty());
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
    let filter = |name| json!({"kinds":["zone_fill_unavailable"],"nets":[name]});
    check(&s, json!({"kinds":["zone_fill_unavailable"]}), 1);
    check(&s, filter(name), 1);
    check(&s, filter("zonenet"), 0);

    let label = s.project().unwrap().net_labels()[0].object_id();
    s.apply(crate::net_labels::DELETE, &json!({"id":label,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(view(&s).zone_net_state(net), "retired");
    check(&s, json!({"kinds":["zone_fill_unavailable"]}), 1);
    check(&s, filter(name), 0);
}

/// A gap 4 nm below the 0.2 mm clearance, just past the 3 nm rounding slack, reads `0.199 mm`,
/// not the rule value rounded up (#1871). The track sits 24 996 nm nearer the second pad than in
/// the edge-to-edge test, so the first pad's gap grows from 175 000 nm to 199 996 nm.
#[test]
fn a_gap_just_below_the_clearance_never_reads_as_the_rule() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let (a, b) = two_net_pads(&s);
    let x = (a.x_nm + b.x_nm) / 2 + (b.x_nm - a.x_nm).signum() * 24_996;
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":a.y_nm - 2_000_000},{"x_nm":x,"y_nm":a.y_nm + 2_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    let messages: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::Clearance).map(|v| v.message.as_str()).collect();
    assert!(messages.iter().any(|m| m.starts_with("Clearance 0.199 mm is below the 0.200 mm rule")), "{messages:#?}");
    assert!(!messages.iter().any(|m| m.contains("Clearance 0.200 mm")), "{messages:#?}");
}

/// A 199 100 nm gap against a 199 400 nm rule reads `0.1991 mm` against `0.1994 mm`: the rule
/// keeps its exact value and the gap gains the decimal it needs, instead of both reading
/// `0.199 mm` (#1871). The track sits 24 100 nm off centre, so the gaps are 199 100 nm and
/// 150 900 nm.
#[test]
fn a_rule_between_micrometres_reads_exactly_beside_the_gap() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let (a, b) = two_net_pads(&s);
    let x = (a.x_nm + b.x_nm) / 2 + (b.x_nm - a.x_nm).signum() * 24_100;
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":a.y_nm - 2_000_000},{"x_nm":x,"y_nm":a.y_nm + 2_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = view(&s).check_design(Rules { clearance_nm: 199_400, ..Rules::default() });
    let messages: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::Clearance).map(|v| v.message.as_str()).collect();
    assert!(messages.iter().any(|m| m.starts_with("Clearance 0.1991 mm is below the 0.1994 mm rule")), "{messages:#?}");
    assert!(messages.iter().any(|m| m.starts_with("Clearance 0.1509 mm is below the 0.1994 mm rule")), "{messages:#?}");
    assert!(!messages.iter().any(|m| m.contains("0.199 mm")), "{messages:#?}");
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

/// The ring of an ordinary plated pad, with one land for all layers, is measured like a via's:
/// the header's 1.7 mm lands around 1 mm holes leave 0.35 mm. The background check agrees.
#[test]
fn ordinary_plated_pads_need_the_minimum_ring() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    let definition = crate::board::definition::basic_components("header-1x02-254").unwrap();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let footprint = view(&s).footprints().next().unwrap().id;
    let rings = |least: i64| {
        let report = s.check_design(&json!({"min_annular_ring_nm":least})).unwrap();
        let mut job = s.design_check_job(&json!({"min_annular_ring_nm":least})).unwrap();
        while !job.step(1) {}
        assert_eq!(json!(job.take_report().unwrap()), report);
        let found: Vec<_> = report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "annular_ring").cloned().collect();
        found
    };
    assert_eq!(rings(350_000), Vec::<Value>::new());
    let found = rings(400_000);
    let mut items: Vec<_> = found.iter().map(|v| v["items"][0].as_str().unwrap().to_owned()).collect();
    items.sort();
    assert_eq!(items, ["1", "2"].map(|pad| format!("{footprint}:{pad}")));
    assert_eq!(found[0]["message"], "Plated pad annular ring is 0.350 mm, below the 0.400 mm minimum");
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

/// Verify a fabrication profile tightens only weaker hard minimums for one check without mutating
/// saved board rules or undo history, and matches direct and resumable check outputs.
#[test]
fn fabrication_profile_raises_only_weaker_design_minimums_for_one_check() {
    let mut s = routed_fixture();
    outline(&mut s);
    let board = view(&s).target.board;
    let rules = Rules { clearance_nm: 100_000, ..Rules::default() };
    s.apply(crate::SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    // A 0.16 mm track offset 0.025 mm in the 0.45 mm gap leaves 0.12 and 0.17 mm.
    let (a, b) = two_net_pads(&s);
    let x = (a.x_nm + b.x_nm) / 2 - 25_000;
    let points = json!([{"x_nm":x,"y_nm":a.y_nm-2_000_000},{"x_nm":x,"y_nm":a.y_nm+2_000_000}]);
    s.apply(ADD_TRACKS, &json!({"layer":copper_layers(&s)[0],"width_nm":160_000,"points":points,"expected_revision":s.revision()})).unwrap();
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let history = (s.revision(), s.undo.len(), s.redo.len());
    let baseline = s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap();
    assert_eq!(baseline["design_check"], json!(view(&s).check_design(rules)));
    assert!(baseline["design_check"]["counts"].get("clearance").is_none());

    let id = Uuid::from_u128(7);
    let profile = json!({"format":crate::board::fabrication_profile::CURRENT_FORMAT,"id":id,"revision":1,"name":"Standard",
        "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},"units":{"length":"nm","ratio":"1"},
        "constraints":{"copper":{"min_copper_spacing_nm":150_000,"min_trace_width_nm":180_000,"copper_to_edge_clearance_nm":400_000},
                       "holes":{"min_via_land_diameter_nm":600_000,"min_annular_ring_nm":120_000}}});
    let mut params = json!({"board":board,"fabrication_profile":profile});
    let report = &s.execute(CHECK_DESIGN, &params).unwrap()["design_check"];
    super::finding_tests::validate_report(report);
    assert_eq!(report["counts"]["clearance"], 1);
    let gap = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "clearance").unwrap();
    assert!(gap["message"].as_str().unwrap().contains("0.120 mm"), "{gap}");
    for (field, value, entry) in [
        ("clearance_nm", 150_000, "copper.min_copper_spacing_nm"),
        ("min_track_width_nm", 180_000, "copper.min_trace_width_nm"),
        ("edge_clearance_nm", 400_000, "copper.copper_to_edge_clearance_nm"),
        ("min_via_diameter_nm", 600_000, "holes.min_via_land_diameter_nm"),
        ("min_annular_ring_nm", 120_000, "holes.min_annular_ring_nm"),
    ] {
        assert_eq!(report["rules"][field], value);
        assert_eq!(report["sources"][field], json!({"kind":"fabrication_profile","profile":id,"revision":1,"entry":entry}));
    }
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), *report);
    params["clearance_nm"] = json!(200_000);
    let overridden = s.check_design(&params).unwrap();
    assert_eq!(overridden["sources"]["clearance_nm"]["kind"], "request");
    assert_eq!(overridden["counts"]["clearance"], 2);
    assert_eq!(overridden["below_profile"], report["below_profile"]);
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), overridden);
    params["fabrication_profile"]["revision"] = json!(0);
    assert!(matches!(s.execute(CHECK_DESIGN, &params), Err(CommandError::InvalidParams(_))));
    assert!(matches!(s.design_check_job(&params), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap(), baseline);
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);

    let stronger = Rules { clearance_nm: 200_000, ..rules };
    s.apply(crate::SET_RULES, &json!({"board":board,"rules":stronger,"expected_revision":s.revision()})).unwrap();
    let report = s.check_design(&json!({"board":board,"fabrication_profile":profile})).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["rules"]["clearance_nm"], 200_000);
    assert_eq!(report["sources"]["clearance_nm"]["kind"], "board");
    assert_eq!(report["counts"]["clearance"], 2);
}

/// Verify valid profile trace minimums (including >10 mm) behave consistently on default and
/// authored boards for direct and resumable checks, while authored boards still reject
/// contradictory via bounds and ignore unused routing preferences.
#[test]
fn fabrication_profile_revalidates_combined_hard_limits_for_authored_boards() {
    let profile_id = Uuid::from_u128(8);
    let profile_with = |copper: Value, holes: Value| {
        json!({
            "format": crate::board::fabrication_profile::CURRENT_FORMAT,
            "id": profile_id,
            "revision": 1,
            "name": "Bounds check",
            "version_date": "2026-12-21",
            "provenance": {"document": "Synthetic capability table"},
            "units": {"length": "nm", "ratio": "1"},
            "constraints": {"copper": copper, "holes": holes},
        })
    };

    let mut s = routed_fixture();
    outline(&mut s);
    track_mm(&mut s, (0.0, 20.0), (5.0, 20.0));
    let board = view(&s).target.board;
    let wide_trace = profile_with(json!({"min_trace_width_nm": 12_000_000}), json!({}));
    let wide_trace_params = json!({"board": board, "fabrication_profile": wide_trace});
    let default_wide = &s.execute(CHECK_DESIGN, &wide_trace_params).unwrap()["design_check"];
    super::finding_tests::validate_report(default_wide);
    assert_eq!(default_wide["rules"]["min_track_width_nm"], 12_000_000);
    assert_eq!(
        default_wide["sources"]["min_track_width_nm"],
        json!({"kind": "fabrication_profile", "profile": profile_id, "revision": 1, "entry": "copper.min_trace_width_nm"})
    );
    assert_eq!(default_wide["counts"]["track_width"], 1);
    let mut job = s.design_check_job(&wide_trace_params).unwrap();
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), *default_wide);

    // Unauthored board keeps the diagnostic exception even when profile minimums exceed a maximum.
    let too_wide_land = profile_with(json!({}), json!({"min_via_land_diameter_nm": 700_000}));
    let diagnostic = json!({"board": board, "max_via_diameter_nm": 600_000, "fabrication_profile": too_wide_land});
    let report = &s.execute(CHECK_DESIGN, &diagnostic).unwrap()["design_check"];
    super::finding_tests::validate_report(report);
    assert_eq!(report["rules"]["min_via_diameter_nm"], 700_000);
    assert_eq!(report["rules"]["max_via_diameter_nm"], 600_000);
    assert!(s.design_check_job(&diagnostic).is_ok());

    // Authored board matches the default board for a 12 mm profile trace minimum while rejecting
    // contradictory via bounds on both direct and resumable paths.
    let authored = Rules {
        min_track_width_nm: 150_000,
        preferred_track_width_nm: 200_000,
        min_via_diameter_nm: 450_000,
        max_via_diameter_nm: 600_000,
        preferred_via_diameter_nm: 500_000,
        min_via_drill_nm: 300_000,
        max_via_drill_nm: 400_000,
        preferred_via_drill_nm: 300_000,
        min_annular_ring_nm: 100_000,
        ..Rules::default()
    };
    s.apply(crate::SET_RULES, &json!({"board": board, "rules": authored, "expected_revision": s.revision()})).unwrap();

    let authored_wide = &s.execute(CHECK_DESIGN, &wide_trace_params).unwrap()["design_check"];
    super::finding_tests::validate_report(authored_wide);
    assert_eq!(authored_wide["rules"]["min_track_width_nm"], 12_000_000);
    assert_eq!(authored_wide["sources"]["min_track_width_nm"], default_wide["sources"]["min_track_width_nm"]);
    assert_eq!(authored_wide["counts"]["track_width"], default_wide["counts"]["track_width"]);
    let mut job = s.design_check_job(&wide_trace_params).unwrap();
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), *authored_wide);

    for profile in [
        too_wide_land,
        profile_with(json!({}), json!({"min_via_land_diameter_nm": 12_000_000})),
        profile_with(json!({}), json!({"min_annular_ring_nm": 160_000})),
    ] {
        let params = json!({"board": board, "fabrication_profile": profile});
        assert!(matches!(s.execute(CHECK_DESIGN, &params), Err(CommandError::InvalidParams(_))));
        assert!(matches!(s.design_check_job(&params), Err(CommandError::InvalidParams(_))));
    }

    // Tightening past unused routing preferences stays valid when hard bounds remain feasible.
    let past_preferences =
        profile_with(json!({"min_trace_width_nm": 250_000}), json!({"min_via_land_diameter_nm": 550_000, "min_annular_ring_nm": 120_000}));
    let ok_params = json!({"board": board, "fabrication_profile": past_preferences});
    let report = &s.execute(CHECK_DESIGN, &ok_params).unwrap()["design_check"];
    super::finding_tests::validate_report(report);
    assert_eq!(report["rules"]["min_track_width_nm"], 250_000);
    assert_eq!(report["rules"]["min_via_diameter_nm"], 550_000);
    assert_eq!(report["rules"]["min_annular_ring_nm"], 120_000);
    assert!(s.design_check_job(&ok_params).is_ok());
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
    assert_eq!(json!(across[0])["measure"]["crosses"], true);
    super::finding_tests::validate_report(&json!(report));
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
/// Build a validated library footprint holding plated circular drills, a plated slot, an SMD pad,
/// non-plated circular holes and non-plated mechanical slots, and place it on a board.
pub(super) fn mixed_holes_board(setup_layers: bool) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    if setup_layers {
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    }
    place_mixed_holes(&mut s, 2_000_000);
    s
}

fn place_mixed_holes(s: &mut Session, x_nm: i64) {
    use crate::{
        ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        board::{
            definition::{CURRENT_FORMAT, CircularNpth, CopperBinding, FootprintDefinition, PadShape, RectPad, Source},
            slot::{MechanicalSlot, PlatedSlot},
        },
    };
    let library_id = "mixed-holes-lib";
    let definition = FootprintDefinition {
        format: CURRENT_FORMAT.into(),
        library: library_id.into(),
        id: "mixed-holes-test".into(),
        revision: 1,
        name: "Mixed Holes Fixture".into(),
        license: "MIT".into(),
        source: Source { kind: "test".into(), reference: "local".into(), locator: "mixed-holes".into() },
        pads: vec![
            // Pad 1: large 6.0 mm plated circular drill (PTH max-limit test).
            RectPad {
                number: "1".into(),
                center: Point { x_nm: 0, y_nm: 0 },
                width_nm: 7_000_000,
                height_nm: 7_000_000,
                rotation: 0,
                shape: PadShape::Circle,
                corner_radius_nm: 0,
                copper: CopperBinding::AllCopper,
                drill_nm: Some(6_000_000),
                plated_slot: None,
                finished_hole: None,
                castellated: false,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
            },
            // Pad 2: 0.3 mm plated circular drill (PTH min-limit and boundary test).
            RectPad {
                number: "2".into(),
                center: Point { x_nm: 10_000_000, y_nm: 0 },
                width_nm: 1_000_000,
                height_nm: 1_000_000,
                rotation: 0,
                shape: PadShape::Circle,
                corner_radius_nm: 0,
                copper: CopperBinding::AllCopper,
                drill_nm: Some(300_000),
                plated_slot: None,
                finished_hole: None,
                castellated: false,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
            },
            // Pad 3: 0.5 mm x 1.5 mm plated slot (measured by width 0.5 mm, not length 1.5 mm).
            RectPad {
                number: "3".into(),
                center: Point { x_nm: 0, y_nm: 10_000_000 },
                width_nm: 2_200_000,
                height_nm: 1_200_000,
                rotation: 0,
                shape: PadShape::Oval,
                corner_radius_nm: 0,
                copper: CopperBinding::AllCopper,
                drill_nm: None,
                plated_slot: Some(PlatedSlot::new(500_000, 1_500_000, 0).unwrap()),
                finished_hole: None,
                castellated: false,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
            },
            // Pad 4: SMD pad with no drill or slot — must never trigger drill range findings.
            RectPad {
                number: "4".into(),
                center: Point { x_nm: 10_000_000, y_nm: 10_000_000 },
                width_nm: 1_200_000,
                height_nm: 800_000,
                rotation: 0,
                shape: PadShape::Rectangle,
                corner_radius_nm: 0,
                copper: CopperBinding::ComponentSide,
                drill_nm: None,
                plated_slot: None,
                finished_hole: None,
                castellated: false,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
            },
        ],
        non_plated_holes: vec![
            CircularNpth { center: Point { x_nm: 5_000_000, y_nm: 5_000_000 }, diameter_nm: 400_000, machining: Vec::new(), finished_hole: None },
            CircularNpth { center: Point { x_nm: 5_000_000, y_nm: 15_000_000 }, diameter_nm: 200_000, machining: Vec::new(), finished_hole: None },
            CircularNpth { center: Point { x_nm: 15_000_000, y_nm: 5_000_000 }, diameter_nm: 8_000_000, machining: Vec::new(), finished_hole: None },
        ],
        mechanical_slots: vec![
            // Slot 1: 0.6 mm x 2.0 mm non-plated slot (measured by width 0.6 mm, not length 2.0 mm).
            MechanicalSlot {
                center: Point { x_nm: 25_000_000, y_nm: 5_000_000 },
                width_nm: 600_000,
                length_nm: 2_000_000,
                rotation_mdeg: 0,
                mounting_mask: false,
                opposite_mask: false,
            },
            // Slot 2: 0.3 mm x 1.2 mm non-plated slot (NPTH slot min-limit and boundary test).
            MechanicalSlot {
                center: Point { x_nm: 25_000_000, y_nm: 15_000_000 },
                width_nm: 300_000,
                length_nm: 1_200_000,
                rotation_mdeg: 90_000,
                mounting_mask: false,
                opposite_mask: false,
            },
            // Slot 3: 5.0 mm x 8.0 mm non-plated slot (NPTH slot max-limit and boundary test).
            MechanicalSlot {
                center: Point { x_nm: 35_000_000, y_nm: 5_000_000 },
                width_nm: 5_000_000,
                length_nm: 8_000_000,
                rotation_mdeg: 0,
                mounting_mask: false,
                opposite_mask: false,
            },
        ],
        user_layers: Vec::new(),
        layer_artwork: Vec::new(),
        fields: Vec::new(),
        process: None,
        net_ties: Vec::new(),
        jumper_groups: Vec::new(),
        rule_areas: Vec::new(),
        assets: Vec::new(),
        imported_body_models: Vec::new(),
        reference_images: Vec::new(),
        outline_cutouts: Vec::new(),
        outline_segments: Vec::new(),
        graphics: Vec::new(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: None,
        reference_offset: None,
        assembly_label: None,
        orientation: None,
        courtyard_required: false,
    };
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":library_id,"name":"Mixed Holes Lib","license":"MIT"});
    s.execute(
        "library.load_source",
        &json!({"source":"mixed-holes-test","documents":{
            "library.json":manifest.to_string(),
            "footprints/mixed.json":serde_json::to_string(&definition).unwrap(),
        }}),
    )
    .unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":library_id,"definition":"mixed-holes-test","definition_revision":1,"mapping":{"1":["1","3","4"],"2":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":3_000_000,"expected_revision":s.revision()})).unwrap();
}

#[test]
fn a_merged_drill_waiver_follows_the_renumbered_footprint() {
    use crate::persistence::{decode_documents, encode_documents};
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let base = encode_documents(s.snapshot().unwrap()).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    let params = json!({"board":board,"min_non_plated_drill_nm":300_000});
    let hole = |report: &Value| report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "non_plated_drill").unwrap().clone();
    let add = |x_nm: i64, reference: &str, waive: bool| {
        let mut copy = Session::default();
        copy.open_snapshot(decode_documents(&base).unwrap());
        place_mixed_holes(&mut copy, x_nm);
        let symbol = copy.project().unwrap().symbols()[0].id();
        copy.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":reference,"value":"10k","expected_revision":copy.revision()}))
            .unwrap();
        let finding = hole(&copy.check_design(&params).unwrap());
        if waive {
            let accept = json!({"board":board,"finding":finding,"reason":"Agreed","expected_revision":copy.revision()});
            copy.apply(super::waivers::WAIVE_FINDING, &accept).unwrap();
        }
        (encode_documents(copy.snapshot().unwrap()).unwrap(), finding)
    };
    let (ours, first) = add(2_000_000, "R50", false);
    let (theirs, second) = add(52_000_000, "R60", true);
    assert_eq!(first["items"], second["items"]);
    assert_ne!(first["at"], second["at"]);
    let merged = crate::project_merge::merge(&base, &ours, &theirs, None).unwrap();
    s.open_snapshot(decode_documents(&merged.documents).unwrap());
    let report = s.check_design(&params).unwrap();
    assert_eq!(hole(&report), first);
    let waived = &report["waived"][0]["finding"];
    assert_eq!(waived["at"], second["at"]);
    assert_ne!(waived["items"], first["items"]);
}

#[test]
fn merged_drill_limit_preserves_a_cleared_pad_override() {
    use crate::{
        SET_RULES,
        board::{padstack::SET_PAD_PROPERTIES, rules::Values},
        persistence::{decode_documents, encode_documents, test_board_path},
    };
    let mut s = mixed_holes_board(true);
    let board = view(&s).target.board;
    let fp = view(&s).footprints().next().unwrap().id.clone();
    let mut revised = view(&s).pad_properties(&fp, "4").unwrap().default.clone();
    revised.height_nm += 100_000;
    let base = encode_documents(s.snapshot().unwrap()).unwrap();
    for properties in [json!(revised), Value::Null] {
        let params = json!({"footprint":fp,"pad":"4","properties":properties,"expected_revision":s.revision()});
        s.apply(SET_PAD_PROPERTIES, &params).unwrap();
    }
    let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(decode_documents(&base).unwrap());
    let rules = Values { min_non_plated_drill_nm: 300_000, ..Values::default() };
    s.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    let limits = encode_documents(s.snapshot().unwrap()).unwrap();
    let merged = crate::project_merge::merge(&base, &cleared, &limits, None).unwrap().documents;
    let record: Value = serde_json::from_slice(&merged[&test_board_path(&merged)]).unwrap();
    assert_eq!(record["format"], "pcbcraft-board/98");
    assert_eq!(record["pad_override_format"], true);
    s.open_snapshot(decode_documents(&merged).unwrap());
    s.apply(SET_RULES, &json!({"board":board,"rules":null,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), cleared);
}

#[test]
fn merged_drill_resets_omit_the_last_two_waivers() {
    use super::waivers::{REMOVE_WAIVER, WAIVE_FINDING};
    use crate::{
        SET_RULES,
        board::rules::Values,
        persistence::{decode_documents, encode_documents, test_board_path},
    };
    let mut s = mixed_holes_board(true);
    let board = view(&s).target.board;
    let set = |s: &mut Session, rules: Values| {
        s.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    };
    let core = Values { clearance_nm: 240_000, ..Values::default() };
    set(&mut s, core);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    set(&mut s, Values { min_non_plated_drill_nm: 300_000, max_plated_drill_nm: 5_000_000, ..core });
    let report = s.check_design(&json!({"board":board})).unwrap();
    for kind in ["non_plated_drill", "plated_drill"] {
        let finding = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == kind).unwrap();
        let accept = json!({"board":board,"finding":finding,"reason":"Agreed","expected_revision":s.revision()});
        s.apply(WAIVE_FINDING, &accept).unwrap();
    }
    let base = encode_documents(s.snapshot().unwrap()).unwrap();
    let reset = |kind: Kind, rules: Values| {
        let mut copy = Session::default();
        copy.open_snapshot(decode_documents(&base).unwrap());
        let id = copy.project().unwrap().board.waivers.iter().find(|w| w.kind == kind).unwrap().id;
        copy.apply(REMOVE_WAIVER, &json!({"board":board,"waiver":id,"expected_revision":copy.revision()})).unwrap();
        set(&mut copy, rules);
        encode_documents(copy.snapshot().unwrap()).unwrap()
    };
    let ours = reset(Kind::NonPlatedDrill, Values { max_plated_drill_nm: 5_000_000, ..core });
    let theirs = reset(Kind::PlatedDrill, Values { min_non_plated_drill_nm: 300_000, ..core });
    let mut merged = crate::project_merge::merge(&base, &ours, &theirs, None).unwrap().documents;
    let path = test_board_path(&merged);
    let mut record: Value = serde_json::from_slice(&merged[&path]).unwrap();
    assert!(record.get("waivers").is_none());
    assert_eq!(record["rules"]["format"], "pcbcraft-rules/1");
    assert_eq!(encode_documents(decode_documents(&merged).unwrap()).unwrap(), plain);
    record["waivers"] = json!([]);
    merged.insert(path, serde_json::to_vec(&record).unwrap());
    assert!(decode_documents(&merged).unwrap_err().contains("waivers require board format"));
}

#[test]
fn reopened_drill_waivers_accept_improvements_but_not_the_opposite_bound() {
    use crate::{
        board::padstack::SET_PAD_PROPERTIES,
        persistence::{decode_documents, encode_documents},
    };
    for (accepted, improved, opposite) in [(300_000, 350_000, 500_000), (500_000, 450_000, 300_000)] {
        let mut s = mixed_holes_board(true);
        let board = view(&s).target.board;
        let fp = view(&s).footprints().next().unwrap().id.clone();
        let items = json!([format!("{fp}:2")]);
        let set_drill = |s: &mut Session, diameter| {
            let mut properties = view(s).pad_properties(&fp, "2").unwrap().default.clone();
            properties.drill_nm = Some(diameter);
            let params = json!({"footprint":fp,"pad":"2","properties":properties,"expected_revision":s.revision()});
            s.apply(SET_PAD_PROPERTIES, &params).unwrap();
        };
        if accepted != 300_000 {
            set_drill(&mut s, accepted);
        }
        let params = json!({"board":board,"min_plated_drill_nm":400_000,"max_plated_drill_nm":400_000});
        let report = s.check_design(&params).unwrap();
        let finding = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_drill" && v["items"] == items).unwrap();
        assert_eq!(finding["measure"], json!({"value":accepted,"limit":400_000}));
        let accept = json!({"board":board,"finding":finding,"reason":"Agreed","expected_revision":s.revision()});
        s.apply(super::waivers::WAIVE_FINDING, &accept).unwrap();
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        s.open_snapshot(decode_documents(&saved).unwrap());
        set_drill(&mut s, improved);
        let report = s.check_design(&params).unwrap();
        assert_eq!(report["waived"][0]["finding"]["measure"]["value"], improved);
        assert_eq!(report["counts"]["plated_drill"], 1); // Only pad 1.
        set_drill(&mut s, opposite);
        let report = s.check_design(&params).unwrap();
        assert_eq!(report["stale_waivers"][0]["status"], "limit_changed");
        assert_eq!(report["counts"]["plated_drill"], 2);
        assert!(report.get("waived").is_none());
    }
}

/// A waived request-only limit needs the new board vocabulary even without a saved rule.
#[test]
fn hole_limit_waivers_select_board_98_without_saved_limits() {
    use crate::persistence::{decode_documents, encode_documents, test_board_path};
    let mut s = mixed_holes_board(true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let params = json!({"board":board,"min_non_plated_drill_nm":300_000});
    let report = s.check_design(&params).unwrap();
    let finding = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "non_plated_drill").unwrap();
    assert_eq!(finding["measure"], json!({"value":200_000,"limit":300_000}));
    let accept = json!({"board":board,"finding":finding,"reason":"Agreed","expected_revision":s.revision()});
    s.apply(super::waivers::WAIVE_FINDING, &accept).unwrap();
    assert_eq!(s.check_design(&params).unwrap()["waived"][0]["finding"], *finding);
    let mut saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let mut record: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(record["format"], "pcbcraft-board/98");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    record["format"] = json!("pcbcraft-board/97");
    saved.insert(path, serde_json::to_vec(&record).unwrap());
    assert!(decode_documents(&saved).unwrap_err().contains("drill and slot limits require pcbcraft-board/98"));
}

/// Piece done test and per-hole-kind drill range enforcement:
/// - 0.4 mm NPTH under 0.5 mm min and 0.12 mm via under 0.15 mm min each produce 1 finding (no duplicate via finding).
/// - 0.2 mm NPTH < 0.3 mm min, 6 mm PTH > 5 mm max, plated slot measured by width (not length), NPTH max.
/// - Exact min/max boundary equality passes; SMD pads are never flagged; check is read-only.
/// - Direct check and incremental CheckJob agree across budgets; rotated/bottom transforms and unconfigured stackup work.
#[test]
fn per_hole_kind_drill_size_ranges_done_test_boundaries_and_parity() {
    use crate::{SET_RULES, board::rules::set_rules_params, persistence::encode_documents};
    let mut s = mixed_holes_board(true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let fp = view(&s).footprints().next().unwrap().id.clone();
    // Add a 0.12 mm drill via (0.4 mm diameter => 0.14 mm annular ring >= 0.1 mm default).
    s.apply(
        ADD_VIA,
        &json!({"board":board,"at":{"x_nm":18_000_000,"y_nm":18_000_000},"via_diameter_nm":400_000,"via_drill_nm":120_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let via_id = s.project().unwrap().board.vias[0].id.to_string();

    // Default rules pass every supported hole size without findings.
    let default_report = check(&s);
    for kind in [Kind::ViaDrill, Kind::PlatedDrill, Kind::PlatedSlotWidth, Kind::NonPlatedDrill, Kind::NonPlatedSlotWidth] {
        assert_eq!(count(&default_report, kind), 0, "unexpected {kind:?} on default rules");
    }

    // Done test: 0.4 mm NPTH under 0.5 mm min and 0.12 mm via under 0.15 mm min each give 1 finding
    // (on a board with 0.4 mm and 0.2 mm NPTH we check both exact NPTH findings, and separately a
    // single 0.4 mm NPTH case via request override 0.3 mm vs 0.5 mm).
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_rev = s.revision();
    let report = s
        .check_design(&json!({
            "board": board,
            "min_via_drill_nm": 150_000,
            "min_non_plated_drill_nm": 500_000,
        }))
        .unwrap();
    // Read-only: revision and persisted bytes are untouched.
    assert_eq!(s.revision(), before_rev);
    assert_eq!(before_docs, encode_documents(s.snapshot().unwrap()).unwrap());
    // Exactly 1 ViaDrill finding (reused existing check, no duplicate) and 2 NPTH findings (0.4 mm and 0.2 mm).
    assert_eq!(report["counts"]["via_drill"], 1);
    assert_eq!(report["counts"]["non_plated_drill"], 2);
    let violations = report["violations"].as_array().unwrap();
    let via_finding = violations.iter().find(|v| v["kind"] == "via_drill").unwrap();
    assert_eq!(via_finding["items"], json!([via_id]));
    assert_eq!(via_finding["at"], json!({"x_nm": 18_000_000, "y_nm": 18_000_000}));
    let npth_1 = violations.iter().find(|v| v["items"] == json!([format!("{fp}:npth:1")])).unwrap();
    assert_eq!(npth_1["kind"], "non_plated_drill");
    assert_eq!(npth_1["at"], json!({"x_nm": 7_000_000, "y_nm": 8_000_000}));
    assert!(
        npth_1["message"].as_str().unwrap().contains("0.400 mm") && npth_1["message"].as_str().unwrap().contains("0.500 mm minimum"),
        "{}",
        npth_1["message"]
    );

    // Issue #1279: 0.2 mm NPTH < 0.3 mm min (0.4 mm NPTH passes!), 6 mm PTH > 5 mm max,
    // plated slot checked by width (0.5 mm) not length (1.5 mm), NPTH max 6 mm flags 8 mm NPTH,
    // and non-plated slots checked by width (0.6 mm passes 0.5..=4.0 mm even though length is 2.0 mm;
    // 0.3 mm < 0.5 mm min and 5.0 mm > 4.0 mm max fail).
    let authored = Rules {
        min_via_drill_nm: 150_000,
        min_plated_drill_nm: 300_000,
        max_plated_drill_nm: 5_000_000,
        min_plated_slot_width_nm: 500_000,
        max_plated_slot_width_nm: 1_000_000,
        min_non_plated_drill_nm: 300_000,
        max_non_plated_drill_nm: 6_000_000,
        min_non_plated_slot_width_nm: 500_000,
        max_non_plated_slot_width_nm: 4_000_000,
        ..Rules::default()
    };
    s.apply(SET_RULES, &set_rules_params(board, s.revision(), Some(authored))).unwrap();
    let report = view(&s).check_design(authored);
    // Pad 2 (0.3 mm == min) passes; Pad 1 (6.0 mm > 5.0 mm max) fails -> 1 PlatedDrill.
    assert_eq!(count(&report, Kind::PlatedDrill), 1, "{report:#?}");
    let pth = report.violations.iter().find(|v| v.kind == Kind::PlatedDrill).unwrap();
    assert_eq!(pth.items, vec![format!("{fp}:1")]);
    assert_eq!(pth.at, Point { x_nm: 2_000_000, y_nm: 3_000_000 });
    assert!(pth.message.contains("6.000 mm") && pth.message.contains("5.000 mm maximum"), "{}", pth.message);
    // Pad 3 slot (0.5 mm width == min, <= 1.0 mm max even though length is 1.5 mm) passes -> 0 PlatedSlotWidth.
    assert_eq!(count(&report, Kind::PlatedSlotWidth), 0, "{report:#?}");
    // NPTH 1 (0.4 mm inside 0.3..6 mm) passes; NPTH 2 (0.2 mm < 0.3 mm) and NPTH 3 (8 mm > 6 mm) fail -> 2 NonPlatedDrill.
    assert_eq!(count(&report, Kind::NonPlatedDrill), 2, "{report:#?}");
    let npth_low = report.violations.iter().find(|v| v.items == vec![format!("{fp}:npth:2")]).unwrap();
    assert_eq!(npth_low.kind, Kind::NonPlatedDrill);
    assert!(npth_low.message.contains("0.200 mm") && npth_low.message.contains("0.300 mm minimum"), "{}", npth_low.message);
    let npth_high = report.violations.iter().find(|v| v.items == vec![format!("{fp}:npth:3")]).unwrap();
    assert_eq!(npth_high.kind, Kind::NonPlatedDrill);
    assert!(npth_high.message.contains("8.000 mm") && npth_high.message.contains("6.000 mm maximum"), "{}", npth_high.message);
    // Non-plated slot 1 (0.6 mm width, 2.0 mm length) passes 0.5..=4.0 mm; slot 2 (0.3 mm < 0.5 mm)
    // and slot 3 (5.0 mm > 4.0 mm) fail -> 2 NonPlatedSlotWidth.
    assert_eq!(count(&report, Kind::NonPlatedSlotWidth), 2, "{report:#?}");
    let np_slot_low = report.violations.iter().find(|v| v.items == vec![format!("{fp}:np_slot:2")]).unwrap();
    assert_eq!(np_slot_low.kind, Kind::NonPlatedSlotWidth);
    assert_eq!(np_slot_low.at, Point { x_nm: 27_000_000, y_nm: 18_000_000 });
    assert!(np_slot_low.message.contains("0.300 mm") && np_slot_low.message.contains("0.500 mm minimum"), "{}", np_slot_low.message);
    let np_slot_high = report.violations.iter().find(|v| v.items == vec![format!("{fp}:np_slot:3")]).unwrap();
    assert_eq!(np_slot_high.kind, Kind::NonPlatedSlotWidth);
    assert_eq!(np_slot_high.at, Point { x_nm: 37_000_000, y_nm: 8_000_000 });
    assert!(np_slot_high.message.contains("5.000 mm") && np_slot_high.message.contains("4.000 mm maximum"), "{}", np_slot_high.message);
    // Verify non-plated slot 1 (0.6 mm width, 2.0 mm length) passes max 1.0 mm (checked by width, not length).
    let np_slot_width_not_length = s.check_design(&json!({"board": board, "max_non_plated_slot_width_nm": 1_000_000})).unwrap();
    let np_slot_items: Vec<_> = np_slot_width_not_length["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "non_plated_slot_width")
        .map(|v| v["items"].clone())
        .collect();
    assert!(!np_slot_items.contains(&json!([format!("{fp}:np_slot:1")])), "0.6 mm x 2.0 mm slot should pass 1.0 mm max width: {np_slot_items:?}");
    // SMD pad 4 is never flagged.
    let smd_key = format!("{fp}:4");
    assert!(report.violations.iter().all(|v| !v.items.iter().any(|i| i == &smd_key)));

    // Plated slot below minimum (0.5 mm < 0.6 mm min).
    let slot_small = s.check_design(&json!({"board": board, "min_plated_slot_width_nm": 600_000})).unwrap();
    assert_eq!(slot_small["counts"]["plated_slot_width"], 1);
    let slot_v = slot_small["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_slot_width").unwrap();
    assert_eq!(slot_v["items"], json!([format!("{fp}:3")]));
    assert!(
        slot_v["message"].as_str().unwrap().contains("0.500 mm") && slot_v["message"].as_str().unwrap().contains("0.600 mm minimum"),
        "{}",
        slot_v["message"]
    );

    // Exact boundary equality passes for every hole kind.
    let exact = Rules {
        min_via_drill_nm: 120_000,
        max_via_drill_nm: 120_000,
        preferred_via_drill_nm: 120_000,
        min_plated_drill_nm: 300_000,
        max_plated_drill_nm: 6_000_000,
        min_plated_slot_width_nm: 500_000,
        max_plated_slot_width_nm: 500_000,
        min_non_plated_drill_nm: 200_000,
        max_non_plated_drill_nm: 8_000_000,
        min_non_plated_slot_width_nm: 300_000,
        max_non_plated_slot_width_nm: 5_000_000,
        ..Rules::default()
    };
    s.apply(SET_RULES, &set_rules_params(board, s.revision(), Some(exact))).unwrap();
    let clean = view(&s).check_design(exact);
    for kind in [Kind::ViaDrill, Kind::PlatedDrill, Kind::PlatedSlotWidth, Kind::NonPlatedDrill, Kind::NonPlatedSlotWidth] {
        assert_eq!(count(&clean, kind), 0, "boundary equality failed for {kind:?}: {clean:#?}");
    }

    // Reset board rules to defaults before testing slot max (plated 0.5 mm > 0.4 mm max;
    // non-plated 0.6 mm & 5.0 mm > 0.4 mm max) + direct/CheckJob parity.
    s.apply(SET_RULES, &set_rules_params(board, s.revision(), None)).unwrap();
    let over_slot_params = json!({"board": board, "max_plated_slot_width_nm": 400_000, "max_non_plated_slot_width_nm": 400_000});
    let over_slot = s.check_design(&over_slot_params).unwrap();
    assert_eq!(over_slot["counts"]["plated_slot_width"], 1);
    assert_eq!(over_slot["counts"]["non_plated_slot_width"], 2);
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&over_slot_params).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), over_slot, "budget={budget}");
    }

    // Rotated 90° and back-mirrored footprint reports transformed board coordinates for both circular NPTH and mechanical slots.
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":fp,"x_nm":2_000_000,"y_nm":3_000_000,"rotation":90,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    let rotated = s.check_design(&json!({"board": board, "min_non_plated_drill_nm": 500_000, "min_non_plated_slot_width_nm": 700_000})).unwrap();
    let fp_view = view(&s).footprints().next().unwrap();
    let expected_npth_pos = fp_view.non_plated_holes[0].center;
    let rotated_npth = rotated["violations"].as_array().unwrap().iter().find(|v| v["items"] == json!([format!("{fp}:npth:1")])).unwrap();
    assert_eq!(rotated_npth["at"], json!(expected_npth_pos));
    let [cap_a, cap_b] = fp_view.mechanical_slots[0].cap_centres();
    let expected_np_slot_pos = Point { x_nm: (cap_a.x_nm + cap_b.x_nm) / 2, y_nm: (cap_a.y_nm + cap_b.y_nm) / 2 };
    let rotated_np_slot = rotated["violations"].as_array().unwrap().iter().find(|v| v["items"] == json!([format!("{fp}:np_slot:1")])).unwrap();
    assert_eq!(rotated_np_slot["at"], json!(expected_np_slot_pos));

    // Unconfigured stackup board still checks PTH, plated slot, circular NPTH, and non-plated slot drill sizes.
    let unconfigured = mixed_holes_board(false);
    let u_board = unconfigured.project().unwrap().board_target().unwrap().board;
    let u_report = unconfigured
        .check_design(&json!({
            "board": u_board,
            "max_plated_drill_nm": 5_000_000,
            "min_plated_slot_width_nm": 600_000,
            "min_non_plated_drill_nm": 500_000,
            "min_non_plated_slot_width_nm": 500_000,
            "max_non_plated_slot_width_nm": 4_000_000,
        }))
        .unwrap();
    assert_eq!(u_report["counts"]["plated_drill"], 1);
    assert_eq!(u_report["counts"]["plated_slot_width"], 1);
    assert_eq!(u_report["counts"]["non_plated_drill"], 2);
    assert_eq!(u_report["counts"]["non_plated_slot_width"], 2);
}

/// Net-class plated drill and plated slot width limits tighten per net without altering other
/// nets, and contradictory net-class plated drill limits report `NetClassConflict` on drilled pads.
#[test]
fn net_class_plated_drill_and_slot_limits_and_conflicts() {
    use crate::{
        net_classes,
        nets::{self, Anchor, AnchorKind, ClassTarget},
    };
    let mut s = mixed_holes_board(true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let fp = view(&s).footprints().next().unwrap().id.clone();
    let pin = s.project().unwrap().symbols()[0].pins()[1]; // mapped to pad "2" (0.3 mm PTH)
    let p0 = s.project().unwrap().symbols()[0].pins()[0]; // mapped to pads "1", "3" (slot), "4" (SMD)
    s.apply(crate::net_labels::ADD, &json!({"name":"PWR","style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":"SHIELD","style":"global","x_nm":p0.x_nm,"y_nm":p0.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    let project = s.project().unwrap();
    let component = *project.components.keys().next().unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: component,
        terminal: "2".into(),
    };
    s.apply(net_classes::CREATE, &json!({"name":"PowerDrills","rules":{"min_plated_drill_nm":500_000},"expected_revision":s.revision()})).unwrap();
    let high = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "PowerDrills").unwrap().id;
    s.apply(nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor:anchor.clone()},"classes":[high],"expected_revision":s.revision()}))
        .unwrap();
    let report = s.check_design(&json!({"board": board})).unwrap();
    // Pad 2 (0.3 mm) is on PWR -> flagged by net class 0.5 mm min; Pad 1 (6 mm) passes.
    assert_eq!(report["counts"]["plated_drill"], 1, "{report:#}");
    let finding = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_drill").unwrap();
    assert_eq!(finding["items"], json!([format!("{fp}:2")]));
    assert!(
        finding["message"].as_str().unwrap().contains("0.300 mm") && finding["message"].as_str().unwrap().contains("0.500 mm minimum"),
        "{}",
        finding["message"]
    );

    // Add a second class capping max_plated_drill_nm at 0.4 mm -> conflict (min 0.5 > max 0.4) on Pad 2.
    s.apply(net_classes::CREATE, &json!({"name":"SmallDrills","rules":{"max_plated_drill_nm":400_000},"expected_revision":s.revision()})).unwrap();
    let low = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "SmallDrills").unwrap().id;
    s.apply(nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor},"classes":[high, low],"expected_revision":s.revision()})).unwrap();
    let conflict_report = s.check_design(&json!({"board": board})).unwrap();
    assert_eq!(conflict_report["counts"]["net_class_conflict"], 1, "{conflict_report:#}");
    let conflict = conflict_report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "net_class_conflict").unwrap();
    assert_eq!(conflict["items"], json!([format!("{fp}:2")]));

    // Plated slot width limit via net class on terminal "1" flags only pad "3" (plated slot), not pad "1" (PTH) or pad "4" (SMD).
    let slot_anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: s.project().unwrap().id,
        scope: s.project().unwrap().net_scope(),
        occurrence: Uuid::nil(),
        object: component,
        terminal: "1".into(),
    };
    // A 0.2 mm via cannot fit the built-in drill plus two rings. No via consumes that policy here.
    assert!(view(&s).vias().is_empty());
    s.apply(net_classes::CREATE, &json!({"name":"TinyVia","rules":{"max_via_diameter_nm":200_000},"expected_revision":s.revision()})).unwrap();
    let tiny = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "TinyVia").unwrap().id;
    let target = ClassTarget::Derived { anchor: slot_anchor };
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[tiny],"expected_revision":s.revision()})).unwrap();
    let no_via = s.check_design(&json!({"board":board})).unwrap();
    assert_eq!(no_via["counts"]["net_class_conflict"], 1, "{no_via:#}");
    let only = no_via["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "net_class_conflict").unwrap();
    assert_eq!(only["items"], json!([format!("{fp}:2")]));

    s.apply(net_classes::CREATE, &json!({"name":"SlotLimits","rules":{"min_plated_slot_width_nm":600_000},"expected_revision":s.revision()}))
        .unwrap();
    let slot_class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "SlotLimits").unwrap().id;
    s.apply(nets::SET_CLASSES, &json!({"target":target,"classes":[slot_class],"expected_revision":s.revision()})).unwrap();
    let slot_report = s.check_design(&json!({"board": board})).unwrap();
    assert_eq!(slot_report["counts"]["plated_slot_width"], 1, "{slot_report:#}");
    let slot_finding = slot_report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_slot_width").unwrap();
    assert_eq!(slot_finding["items"], json!([format!("{fp}:3")]));

    let incompatible = s.check_design(&json!({"board":board,"max_plated_slot_width_nm":500_000})).unwrap();
    assert_eq!(incompatible["counts"]["net_class_conflict"], 2, "{incompatible:#}");
    assert!(
        incompatible["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| { v["kind"] == "net_class_conflict" && v["items"] == json!([format!("{fp}:3")]) })
    );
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

/// Build a 40×30 mm rounded-rectangle Board Outline with r = 3 mm corners as four straight edges
/// and four clockwise circular arcs through the shared drawing command.
fn rounded_rectangle_board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    let points = [
        p(3_000_000, 0),
        p(37_000_000, 0),
        p(40_000_000, 3_000_000),
        p(40_000_000, 27_000_000),
        p(37_000_000, 30_000_000),
        p(3_000_000, 30_000_000),
        p(0, 27_000_000),
        p(0, 3_000_000),
    ];
    let arcs = [
        json!({"edge":1,"center":p(37_000_000, 3_000_000),"direction":"clockwise"}),
        json!({"edge":3,"center":p(37_000_000, 27_000_000),"direction":"clockwise"}),
        json!({"edge":5,"center":p(3_000_000, 27_000_000),"direction":"clockwise"}),
        json!({"edge":7,"center":p(3_000_000, 3_000_000),"direction":"clockwise"}),
    ];
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"arcs":arcs,"closed":true,"expected_revision":s.revision()})).unwrap();
    s
}

/// Rounded-rectangle board (40×30 mm, r = 3 mm corners): edge-clearance DRC measures radial
/// distance to the true circular arc, not its chord. At the default 0.3 mm edge-clearance rule
/// built into the engine, copper 0.29 mm from the arc
/// reports exactly one edge-clearance violation, while copper 0.31 mm from the arc passes.
/// Save, reopen and save again produce identical bytes.
#[test]
fn rounded_rectangle_arc_edge_clearance_and_round_trip() {
    use crate::persistence::{decode_documents, encode_documents};

    let via_at = |s: &mut Session, radial_gap_nm: i64| {
        // Via diameter 1.0 mm (radius 0.5 mm) placed along the 45° diagonal of the top-right
        // r = 3 mm corner arc centered at (37, 3) mm. Both 0.29 mm and 0.31 mm gaps place the
        // center outside the corner chord (r / sqrt(2) ≈ 2.121 mm), proving true-arc geometry.
        let r_arc = 3_000_000_f64;
        let r_via = 500_000_f64;
        let center_dist = r_arc - r_via - radial_gap_nm as f64;
        let offset = (center_dist / std::f64::consts::SQRT_2).round() as i64;
        s.apply(
            ADD_VIA,
            &json!({"at":{"x_nm":37_000_000 + offset,"y_nm":3_000_000 - offset},"via_diameter_nm":1_000_000,"via_drill_nm":400_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    };

    let mut close = rounded_rectangle_board();
    via_at(&mut close, 290_000);
    let report = check(&close);
    assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
    let finding = report.violations.iter().find(|v| v.kind == Kind::EdgeClearance).unwrap();
    let radial_nm = ((finding.at.x_nm - 37_000_000) as f64).hypot((finding.at.y_nm - 3_000_000) as f64);
    assert!(
        (radial_nm - 2_855_000.0).abs() <= 2.0,
        "marker should sit midway between via edge (2.71 mm) and arc (3.00 mm): {:?} (r={radial_nm})",
        finding.at
    );
    let expected = close.check_design(&json!({})).unwrap();
    let mut job = close.design_check_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(json!(job.take_report().unwrap()), expected);

    let saved = encode_documents(close.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let mut clear = rounded_rectangle_board();
    via_at(&mut clear, 310_000);
    let report = check(&clear);
    assert_eq!(count(&report, Kind::EdgeClearance), 0, "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
}

/// Curved outline fill must close at shared vertices, including quantized cardinal extremities.
#[test]
fn curved_outline_ray_joins_preserve_parity_and_exclude_boundary() {
    const R: i64 = 5_000_000;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for (direction, side) in [("clockwise", 1), ("counterclockwise", -1)] {
        for delta in [-1, 0, 1] {
            for two_arcs in [true, false] {
                let mut s = Session::default();
                s.apply("project.new", &json!({"create_board":true})).unwrap();
                let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
                let (a, b) = (p(0, -R), p(0, R + delta));
                let center = p(0, 0);
                let mut points = vec![a, b];
                let mut arcs = vec![json!({"edge":0,"center":center,"direction":direction})];
                if two_arcs {
                    arcs.push(json!({"edge":1,"center":center,"direction":direction}));
                } else {
                    points.push(p(-side * R, 0));
                }
                s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"arcs":arcs,"closed":true,"expected_revision":s.revision()})).unwrap();
                let outline = view(&s).outline_edges();
                assert!(outline.on_board(center));
                for point in [a, b, p(side * R, 0)] {
                    assert!(!outline.on_board(point), "curved boundary {point:?}");
                }
                if !two_arcs {
                    assert!(!outline.on_board(p(-side * R / 2, -R / 2)), "straight boundary of curved contour");
                }
                for y in [-R - 1, -R, -R + 1, R - 1, R, R + 1] {
                    for x in [-R / 2, R / 2] {
                        assert!(!outline.on_board(p(x, y)), "{direction} {delta} {two_arcs}: ({x}, {y})");
                    }
                }
            }
        }
    }
}

/// Determinant-one crossings can be closer to the query than one f64 ULP at board scale.
#[test]
fn mixed_outline_counts_sub_ulp_line_crossings() {
    const N: i64 = 500_000_000;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (a, b, c) = (p(0, 0), p(N - 1, N), p(0, N));
    for (points, edge, direction) in [([a, b, c], 2, "clockwise"), ([c, b, a], 2, "counterclockwise")] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        s.apply(
            ADD_DRAWING,
            &json!({"layer":layer,"points":points,"closed":true,"expected_revision":s.revision(),
            "arcs":[{"edge":edge,"center":p(0,N/2),"direction":direction}]}),
        )
        .unwrap();
        let outline = view(&s).outline_edges();
        assert!(outline.on_board(p(N - 2, N - 1)), "X intersection is ahead by exactly 1/N nm");
        assert!(!outline.on_board(p(N - 1, N - 1)), "the next integer X is outside");
        assert!(!outline.on_board(p(0, 0)), "authored boundary is excluded");
    }
}

/// The one-nanometer endpoint allowance is not an inter-contour proximity threshold.
#[test]
fn curved_outline_meeting_distinguishes_contact_from_nearness() {
    use crate::board::arc::Direction::{Clockwise, Counterclockwise};
    const R: i64 = 5_000_000;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = |x, r: i64, direction| ArcEdge { center: p(x, 0), start: p(x, -r), end: p(x, r), direction };
    let right = arc(0, R, Clockwise);
    assert!(!arcs_meet(right, arc(2 * R + 1, R, Counterclockwise)));
    assert!(arcs_meet(right, arc(2 * R, R, Counterclockwise)), "external tangency");
    assert!(arcs_meet(right, arc(2 * R - 1, R, Counterclockwise)), "secant");
    assert!(!arcs_meet(right, arc(0, R - 1, Clockwise)), "one-nm concentric gap");
    assert!(arcs_meet(right, ArcEdge { start: p(R, 0), end: p(-R, 0), ..right }), "coincident sweeps overlap in the lower right quadrant");
    let upper_left = ArcEdge { start: p(-R, 0), end: p(-3_000_000, -4_000_000), ..right };
    assert!(!arcs_meet(right, upper_left), "disjoint sweeps on the same circle");
    let contour_of = |edge: ContourEdge| {
        let mut contour = OutlineContour::straight(&[]);
        contour.bounds = edge.bounds();
        contour.edges = vec![edge];
        contour
    };
    let right_contour = contour_of(ContourEdge::Arc(right));
    let line_meets = |a, b| contours_meet(&contour_of(ContourEdge::Line(a, b)), &right_contour);
    for (x, meets) in [(R + 1, false), (R, true), (R - 1, true), (-R, false)] {
        assert_eq!(line_meets(p(x, -R), p(x, R)), meets, "line X={x}");
    }
    assert!(line_meets(p(0, -R), p(-R, -R)), "shared authored endpoint");

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    for r in [R, R - 1] {
        s.apply(
            ADD_DRAWING,
            &json!({"layer":layer,"points":[p(0,-r),p(0,r)],"closed":true,"expected_revision":s.revision(),
            "arcs":[{"edge":0,"center":p(0,0),"direction":"clockwise"},{"edge":1,"center":p(0,0),"direction":"clockwise"}]}),
        )
        .unwrap();
    }
    let outline = view(&s).outline_edges();
    assert_eq!(outline.component_count, 2);
    assert!(outline.ambiguous.is_empty());
    assert!(!outline.on_board(p(0, 0)), "the one-nanometer inset remains a cut-out");
}

/// Separate outlines crossing a radial join are ambiguous even without sweep contact.
#[test]
fn outlines_meet_on_the_radial_join_used_for_fill() {
    use crate::board::arc::Direction::Clockwise;
    const R: i64 = 5_000_000;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (a, b, c) = (p(0, -R), p(R + 1, 0), p(R + 10, -10));
    let center = p(0, 0);
    let arc = ArcEdge { start: a, end: b, center, direction: Clockwise };
    let triangle = [p(R, -1), p(R + 1, 1), p(R + 2, 2)];
    assert!(segment_meets_arc(triangle[0], triangle[1], arc), "horizontal join at X=R+1/2");
    assert!(segment_meets_arc(triangle[2], triangle[0], arc), "horizontal join at X=R+2/3");
    assert!(!segment_meets_arc(p(R + 2, -1), p(R + 2, 1), arc), "no contact past the join");
    assert!(segment_meets_arc(p(R, 0), p(R + 1, 0), arc), "collinear join overlap");
    assert!(!segment_meets_arc(p(R + 2, 0), p(R + 3, 0), arc), "separate collinear segment");
    let crossing_arc = ArcEdge { start: p(R + 2, 1), end: p(R + 2, -3), center: p(R + 2, -1), direction: Clockwise };
    assert!(arcs_meet(arc, crossing_arc) && arcs_meet(crossing_arc, arc), "another sweep crosses only the radial join");
    let separate_arc = ArcEdge { start: p(R + 3, 1), end: p(R + 3, -3), center: p(R + 3, -1), ..crossing_arc };
    assert!(!arcs_meet(arc, separate_arc), "leftmost X meets the join range only at another ordinate");

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[a,b,c],"closed":true,"expected_revision":s.revision(),
        "arcs":[{"edge":0,"center":center,"direction":"clockwise"}]}),
    )
    .unwrap();
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":triangle,"closed":true,"expected_revision":s.revision()})).unwrap();
    let outline = view(&s).outline_edges();
    let mut ids: Vec<_> = view(&s).drawings().into_iter().map(|item| item.id).collect();
    ids.sort_unstable();
    assert_eq!(outline.component_count, 1);
    assert_eq!(outline.ambiguous.len(), 1);
    assert_eq!(outline.ambiguous[0].1, ids);
}

/// True-arc containment classifies copper outside a rounded corner as off-board, and a circular
/// cut-out (two 180° arcs) nested inside a rounded-rectangle outline acts as a board hole.
#[test]
fn curved_outline_containment_and_circular_cut_out() {
    let mut s = rounded_rectangle_board();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});

    // Circular cut-out centered at (20, 15) mm with radius 5 mm, drawn as two semicircles.
    let cutout_points = [p(15_000_000, 15_000_000), p(25_000_000, 15_000_000)];
    let cutout_arcs = [
        json!({"edge":0,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}),
        json!({"edge":1,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}),
    ];
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":cutout_points,"arcs":cutout_arcs,"closed":true,"expected_revision":s.revision()})).unwrap();
    let cutout_id = view(&s).drawings().into_iter().find(|d| d.points.len() == 2).unwrap().id;

    // Via outside the top-right r = 3 mm corner (inside the 40×30 bounding box).
    s.apply(ADD_VIA, &json!({"at":p(39_700_000, 300_000),"via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":s.revision()}))
        .unwrap();
    // Via inside the circular cut-out.
    s.apply(ADD_VIA, &json!({"at":p(20_000_000, 15_000_000),"via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":s.revision()}))
        .unwrap();
    // Via 0.25 mm radially outside the circular cut-out (r = 5 mm, via radius 0.2 mm -> center at 5.45 mm).
    s.apply(ADD_VIA, &json!({"at":p(25_450_000, 15_000_000),"via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":s.revision()}))
        .unwrap();
    // Via 0.35 mm radially outside the circular cut-out (center at 5.55 mm -> clears 0.3 mm rule).
    s.apply(ADD_VIA, &json!({"at":p(14_450_000, 15_000_000),"via_diameter_nm":400_000,"via_drill_nm":200_000,"expected_revision":s.revision()}))
        .unwrap();

    let report = check(&s);
    assert_eq!(count(&report, Kind::OutsideBoard), 2, "{report:#?}");
    assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.kind == Kind::OutsideBoard && v.message == "Copper lies inside a board cut-out" && v.items.contains(&cutout_id.to_string())),
        "{report:#?}"
    );
    assert!(report.violations.iter().any(|v| v.kind == Kind::OutsideBoard && v.message == "Copper lies outside the Board Outline"), "{report:#?}");
}

/// Copper that starts on the interior of a curved Board Outline arc and leaves the board is
/// marked at the strictly outside point, not on the arc boundary where it starts.
#[test]
fn copper_starting_on_a_curved_outline_arc_is_marked_off_the_board() {
    let mut s = rounded_rectangle_board();
    let front = copper_layers(&s)[0];
    // (38.8, 0.6) mm lies exactly on the top-right r = 3 mm corner arc centered at (37, 3) mm
    // because 1.8^2 + 2.4^2 = 3.0^2, while (42, 0.6) mm is strictly outside.
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":200_000,"points":[{"x_nm":38_800_000,"y_nm":600_000},{"x_nm":42_000_000,"y_nm":600_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let leaving = view(&s).tracks()[0].id.to_string();
    for report in [check(&s), job_report(&s)] {
        let found = outline_findings(&report, &leaving);
        assert_eq!(found.len(), 1, "{report:#?}");
        assert_eq!((found[0].kind, found[0].message.as_str()), (Kind::OutsideBoard, "Copper lies outside the Board Outline"));
        assert_eq!(found[0].at, Point { x_nm: 42_000_000, y_nm: 600_000 });
    }
}

/// Author and place a two-pad footprint whose pad 1 is a sharp rectangle (`PadShape::Rectangle`,
/// zero corner radius) centered at `center`, with pad 2 offset by `pad2_offset`, through the
/// shared library, assignment and placement commands.
fn place_sharp_rectangular_pad(s: &mut Session, size_nm: (i64, i64), center: Point, pad2_offset: Point) -> String {
    use crate::authoring::{Action, Item, Kind as AuthoringKind, Primitive};
    use crate::board::definition::PadShape;

    let mut editor = crate::authoring::Session::new(Item::new(AuthoringKind::Footprint).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::Delete { objects: vec![2, 3] }).unwrap();
    let Primitive::Pad { pad: template } = editor.snapshot().objects[&1].clone() else { panic!("pad") };

    let mut pad1 = template.clone();
    pad1.number = "1".into();
    pad1.center = Point { x_nm: 0, y_nm: 0 };
    pad1.shape = PadShape::Rectangle;
    pad1.corner_radius_nm = 0;
    pad1.width_nm = size_nm.0;
    pad1.height_nm = size_nm.1;
    pad1.rotation = 0;
    editor.execute(editor.revision(), Action::Replace { object: 1, primitive: Primitive::Pad { pad: pad1 } }).unwrap();

    let mut pad2 = template;
    pad2.number = "2".into();
    pad2.center = pad2_offset;
    pad2.shape = PadShape::Rectangle;
    pad2.corner_radius_nm = 0;
    pad2.width_nm = 1_000_000;
    pad2.height_nm = 1_000_000;
    pad2.rotation = 0;
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad: pad2 } }).unwrap();

    let definition = editor.snapshot().footprint().unwrap();
    let document = editor.snapshot().export_native().unwrap().to_string();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"DRC pad test library","license":definition.license})
            .to_string();
    s.execute("library.load_source", &json!({"source":"drc-sharp-pad","documents":{"library.json":manifest,"footprints/rect.json":document}}))
        .unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": definition.library,
            "definition": definition.id,
            "definition_revision": definition.revision,
            "mapping": {"1": "1", "2": "2"},
            "unconnected_pads": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":center.x_nm,"y_nm":center.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    let footprint = view(s).footprints().next().unwrap();
    let pad = footprint.pads.iter().find(|pad| pad.number == "1").unwrap();
    assert_eq!(pad.shape, PadShape::Rectangle);
    assert_eq!(pad.corner_radius_nm, 0);
    assert_eq!(pad.center, center);
    footprint.id
}

/// Rounded-rectangle board (40×30 mm, r = 3 mm corners): edge-clearance DRC on a sharp
/// rectangular footprint pad (`Contour.radius == 0`) measures true-arc radial distance through
/// the multi-edge contour path. A pad 0.29 mm from the corner arc is reported at the default
/// 0.3 mm rule with the exact midpoint marker, matches the resumable job, round-trips cleanly
/// through native save/reopen, and passes once moved to 0.31 mm.
#[test]
fn rounded_rectangle_arc_pad_edge_clearance_and_round_trip() {
    use crate::persistence::{decode_documents, encode_documents};

    // Place a 1.0 × 1.0 mm sharp rectangular pad so its top-right corner lies along the (3, -4)/5
    // ray from the top-right r = 3 mm arc center (37, 3) mm. At radial distance 2.71 mm
    // (0.29 mm from the arc), the corner is at (38.626, 0.832) mm — strictly outside the corner
    // chord (x - y = 37.794 > 37) — and the nearest arc point is (38.800, 0.600) mm.
    let mut s = rounded_rectangle_board();
    let footprint = place_sharp_rectangular_pad(
        &mut s,
        (1_000_000, 1_000_000),
        Point { x_nm: 38_126_000, y_nm: 1_332_000 },
        Point { x_nm: -6_000_000, y_nm: 6_000_000 },
    );
    let pad_item = format!("{footprint}:1");

    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
        assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
        let found = item_findings(&report);
        assert_eq!(found.len(), 1, "{report:#?}");
        let finding = found[0];
        assert_eq!(finding.kind, Kind::EdgeClearance);
        assert_eq!(finding.items, vec![pad_item.clone()]);
        assert_eq!(finding.message, "Copper is 0.290 mm from the board edge, below the 0.300 mm rule");
        assert_eq!(finding.at, Point { x_nm: 38_713_000, y_nm: 716_000 });
    }
    assert_eq!(json!(job_report(&s)), s.check_design(&json!({})).unwrap());

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    // Move the top-right corner along the same (3, -4)/5 ray to radial distance 2.69 mm
    // (0.31 mm from the r = 3 mm arc, still strictly outside the corner chord: 38.614 - 0.848 > 37).
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":footprint,"x_nm":38_114_000,"y_nm":1_348_000,"rotation":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::EdgeClearance), 0, "{report:#?}");
        assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
        assert!(item_findings(&report).is_empty(), "{report:#?}");
    }
}

/// Sharp rectangular pad (`Contour.radius == 0`) against a curved board edge whose endpoints lie
/// outside the pad: exact tangency reports zero-distance clearance (and passes at zero required
/// clearance), while an arc bowing into the pad's open core interior with all four corners still
/// on-board reports an outline crossing even at zero required clearance.
#[test]
fn sharp_rectangular_pad_distinguishes_arc_tangency_from_interior_crossing() {
    let mut s = rounded_rectangle_board();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});

    // Circular cut-out centered at (20, 15) mm with radius 5 mm, split at (20, 10) and (20, 20)
    // so the right semicircle sweeps through (25, 15) mm while both arc endpoints stay outside
    // the sharp pad placed to its right.
    let cutout_points = [p(20_000_000, 10_000_000), p(20_000_000, 20_000_000)];
    let cutout_arcs = [
        json!({"edge":0,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}),
        json!({"edge":1,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}),
    ];
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":cutout_points,"arcs":cutout_arcs,"closed":true,"expected_revision":s.revision()})).unwrap();

    // 2.0 × 4.0 mm sharp pad centered at (26, 15) mm: occupies x in [25, 27], y in [13, 17].
    // All four corners lie strictly on-board (hypot(5, 2) > 5), and the left edge is exactly
    // tangent to the cut-out arc at (25, 15) mm without entering the pad's open interior.
    let footprint =
        place_sharp_rectangular_pad(&mut s, (2_000_000, 4_000_000), Point { x_nm: 26_000_000, y_nm: 15_000_000 }, Point { x_nm: 6_000_000, y_nm: 0 });
    let pad_item = format!("{footprint}:1");

    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
        assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
        let found = item_findings(&report);
        assert_eq!(found.len(), 1, "{report:#?}");
        let finding = found[0];
        assert_eq!(finding.kind, Kind::EdgeClearance);
        assert_eq!(finding.items, vec![pad_item.clone()]);
        assert_eq!(finding.message, "Copper is 0.000 mm from the board edge, below the 0.300 mm rule");
        assert_eq!(finding.at, Point { x_nm: 25_000_000, y_nm: 15_000_000 });
    }
    let zero_tangent = view(&s).check_design(Rules { edge_clearance_nm: 0, ..Rules::default() });
    assert_eq!(count(&zero_tangent, Kind::OutsideBoard), 0, "{zero_tangent:#?}");
    assert_eq!(count(&zero_tangent, Kind::EdgeClearance), 0, "{zero_tangent:#?}");

    // Shift the sharp pad 0.1 mm left to x in [24.9, 26.9], y in [13, 17]: all four corners
    // remain strictly on-board (hypot(4.9, 2.0) > 5) and both arc endpoints remain outside the
    // pad, while the arc mid-sweep enters the open core interior (x in (24.9, 25.0]).
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":footprint,"x_nm":25_900_000,"y_nm":15_000_000,"rotation":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
        assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
        let found = item_findings(&report);
        assert_eq!(found.len(), 1, "{report:#?}");
        let finding = found[0];
        assert_eq!(finding.kind, Kind::EdgeClearance);
        assert_eq!(finding.items, vec![pad_item.clone()]);
        assert_eq!(finding.message, "Copper crosses the Board Outline");
        assert_eq!(finding.at.x_nm, 24_900_000);
        assert!((13_000_000..17_000_000).contains(&finding.at.y_nm), "{:?}", finding.at);
    }
    let zero_crossing = view(&s).check_design(Rules { edge_clearance_nm: 0, ..Rules::default() });
    assert_eq!(count(&zero_crossing, Kind::OutsideBoard), 0, "{zero_crossing:#?}");
    assert_eq!(count(&zero_crossing, Kind::EdgeClearance), 1, "{zero_crossing:#?}");
    let found = item_findings(&zero_crossing);
    assert_eq!(found.len(), 1, "{zero_crossing:#?}");
    assert_eq!((found[0].kind, found[0].message.as_str()), (Kind::EdgeClearance, "Copper crosses the Board Outline"));
}

/// Circular copper arcs are checked analytically against curved Board Outline edges (both sync
/// `check_design` and resumable `design_check_job`): a mid-sweep approach with endpoints far from
/// a circular cut-out respects exact clearance equality, a 1 nm deficit passing within the 3 nm
/// rounding slack and a 4 nm deficit failing, exact tangency at zero edge clearance, 1 nm penetration as crossing, and cut-out containment naming the cut-out.
#[test]
fn circular_copper_arc_checked_against_curved_board_outline() {
    use crate::persistence::{decode_documents, encode_documents};

    let mut s = rounded_rectangle_board();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let copper_layer = copper_layers(&s)[0];
    let board = view(&s).target.board;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});

    // Circular cut-out centered at (20, 15) mm with radius 5 mm, drawn as two semicircles.
    let cutout_points = [p(15_000_000, 15_000_000), p(25_000_000, 15_000_000)];
    let cutout_arcs = [
        json!({"edge":0,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}),
        json!({"edge":1,"center":p(20_000_000, 15_000_000),"direction":"clockwise"}),
    ];
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":cutout_points,"arcs":cutout_arcs,"closed":true,"expected_revision":s.revision()}))
        .unwrap();
    let cutout_id = view(&s).drawings().into_iter().find(|d| d.points.len() == 2).unwrap().id.to_string();

    let arc_id = Uuid::from_u128(0xA4C0_0001);
    let arc_name = arc_id.to_string();
    let set_left_semicircle = |s: &mut Session, cx: i64| {
        // Left-facing CW semicircle (radius 3 mm, width 0.2 mm -> half-width 0.1 mm):
        // endpoints at (cx, 18 mm) and (cx, 12 mm) stay > 3.5 mm from the cut-out, while the
        // mid-sweep reaches (cx - 3 mm, 15 mm) facing the cut-out's (25, 15) mm arc.
        s.apply(
            crate::board::arc::SET_ARCS,
            &json!({
                "board": board,
                "expected_revision": s.revision(),
                "arcs": [{
                    "id": arc_id,
                    "layer": copper_layer,
                    "width_nm": 200_000,
                    "center": p(cx, 15_000_000),
                    "start": p(cx, 18_000_000),
                    "end": p(cx, 12_000_000),
                    "direction": "clockwise"
                }]
            }),
        )
        .unwrap();
    };

    // Exact default edge clearance (0.300 mm): mid-sweep at x = 25.4 mm -> gap = 0.4 - 0.1 = 0.300 mm.
    set_left_semicircle(&mut s, 28_400_000);
    for report in [check(&s), job_report(&s)] {
        assert_eq!(report.total, 0, "{report:#?}");
    }
    assert_eq!(s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap()["design_check"], json!(job_report(&s)));

    // Native round-trip preserves both circular copper arcs and curved drawings on pcbcraft-board/85.
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/85");
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_path = crate::persistence::test_board_path(&saved);
    let board_doc: serde_json::Value = serde_json::from_slice(&saved[&board_path]).unwrap();
    assert_eq!(board_doc["format"], "pcbcraft-board/85");
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    // 1 nm below required clearance (gap = 299_999 nm) is within the whole-nanometre rounding
    // slack and passes; 4 nm below (gap = 299_996 nm) fails EdgeClearance, not crossing.
    set_left_semicircle(&mut s, 28_399_999);
    for report in [check(&s), job_report(&s)] {
        assert_eq!(report.total, 0, "{report:#?}");
    }
    set_left_semicircle(&mut s, 28_399_996);
    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
        assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
        assert_eq!(report.violations[0].items, vec![arc_name.clone()]);
        assert_eq!(report.violations[0].message, "Copper is 0.299 mm from the board edge, below the 0.300 mm rule");
    }

    // Exact tangency (gap = 0 nm): passes at edge_clearance_nm = 0, fails clearance (not crossing) at 0.3 mm.
    set_left_semicircle(&mut s, 28_100_000);
    let zero_tangent = view(&s).check_design(Rules { edge_clearance_nm: 0, ..Rules::default() });
    assert_eq!(zero_tangent.total, 0, "{zero_tangent:#?}");
    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
        assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
        assert_eq!(report.violations[0].message, "Copper is 0.000 mm from the board edge, below the 0.300 mm rule");
    }

    // 1 nm penetration (gap = -1 nm) with both endpoints still on-board: crosses even at 0 clearance.
    set_left_semicircle(&mut s, 28_099_999);
    let zero_crossing = view(&s).check_design(Rules { edge_clearance_nm: 0, ..Rules::default() });
    assert_eq!(count(&zero_crossing, Kind::OutsideBoard), 0, "{zero_crossing:#?}");
    assert_eq!(count(&zero_crossing, Kind::EdgeClearance), 1, "{zero_crossing:#?}");
    assert_eq!(zero_crossing.violations[0].message, "Copper crosses the Board Outline");
    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
        assert_eq!(report.violations[0].message, "Copper crosses the Board Outline");
    }

    // Circular copper arc placed inside the circular cut-out: OutsideBoard citing the curved cut-out.
    s.apply(
        crate::board::arc::SET_ARCS,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "arcs": [{
                "id": arc_id,
                "layer": copper_layer,
                "width_nm": 200_000,
                "center": p(20_000_000, 15_000_000),
                "start": p(22_000_000, 15_000_000),
                "end": p(20_000_000, 17_000_000),
                "direction": "clockwise"
            }]
        }),
    )
    .unwrap();
    for report in [check(&s), job_report(&s)] {
        assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");
        assert_eq!(report.violations[0].message, "Copper lies inside a board cut-out");
        assert!(report.violations[0].items.contains(&arc_name), "{report:#?}");
        assert!(report.violations[0].items.contains(&cutout_id), "{report:#?}");
    }
}

/// Pages of the shared command partition the canonical order: walking `next_offset` or the
/// `next` cursor with limits 1 and 2 lists every finding of the default report once, in order, with the full
/// total on each page. The resumable job lists the same page, and an offset past the end
/// lists nothing while still counting every finding.
#[test]
fn paged_reports_list_every_counted_finding_once_in_canonical_order() {
    let mut s = routed_fixture();
    let full = s.check_design(&json!({})).unwrap();
    let total = full["total"].as_u64().unwrap() as usize;
    assert!(total >= 3, "the fixture needs several findings to page: {full:#}");
    assert_eq!(full["violations"].as_array().unwrap().len(), total);
    assert_eq!((full["offset"].clone(), full["limit"].clone(), full["next_offset"].clone()), (json!(0), json!(MAX_LISTED), Value::Null));
    for limit in [1usize, 2] {
        let mut listed = Vec::new();
        let mut offset = Some(0usize);
        while let Some(at) = offset {
            let reply = s.execute(CHECK_DESIGN, &json!({"offset":at,"limit":limit})).unwrap();
            let page = &reply["design_check"];
            assert_eq!(page["total"], full["total"]);
            assert_eq!(page["counts"], full["counts"]);
            assert_eq!((page["offset"].clone(), page["limit"].clone()), (json!(at), json!(limit)));
            let violations = page["violations"].as_array().unwrap();
            assert_eq!(violations.len(), limit.min(total - at), "offset={at} limit={limit}");
            listed.extend(violations.iter().cloned());
            offset = page["next_offset"].as_u64().map(|next| next as usize);
            assert_eq!(offset, (at + limit < total).then_some(at + limit));
        }
        assert_eq!(&listed, full["violations"].as_array().unwrap(), "limit={limit}");

        let mut listed = Vec::new();
        let mut params = json!({"limit":limit});
        loop {
            let page = s.check_design(&params).unwrap();
            assert_eq!((page["total"].clone(), page["offset"].clone()), (full["total"].clone(), json!(listed.len())));
            listed.extend(page["violations"].as_array().unwrap().iter().cloned());
            let Some(next) = page["next"].as_str() else { break };
            params = json!({"limit":limit,"after":next});
        }
        assert_eq!(&listed, full["violations"].as_array().unwrap(), "cursor limit={limit}");
    }

    let params = json!({"offset":1,"limit":2});
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), s.check_design(&params).unwrap());

    for offset in [total, total + 5, MAX_PAGE_OFFSET as usize] {
        let page = s.check_design(&json!({"offset":offset,"limit":3})).unwrap();
        assert_eq!(page["violations"], json!([]), "offset={offset}");
        assert_eq!(page["total"], full["total"]);
        assert_eq!(page["next_offset"], Value::Null);
    }
}

/// Removing the pours between page requests keeps the revision but changes the findings. The
/// report's fingerprint changes with them, so a later page that names the first page's
/// fingerprint is marked stale, through `execute` and the resumable job alike; refilling
/// restores the fingerprint and the page continues the first one again.
#[test]
fn a_page_read_after_the_fill_changed_is_marked_stale() {
    use crate::board::{
        fill::{REFILL_ZONES, UNFILL_ZONES, tests::fixture},
        zones::Connection,
    };
    let mut s = fixture(Connection::Solid, 0);
    let board = view(&s).target.board;
    let first = s.execute(CHECK_DESIGN, &json!({"board":board,"limit":1})).unwrap()["design_check"].clone();
    let fingerprint = first["fingerprint"].as_str().unwrap().to_owned();
    assert_eq!(fingerprint.len(), 32);
    assert!(first.get("stale").is_none(), "a request without a fingerprint has no stale flag");
    let next = json!({"board":board,"offset":1,"limit":1,"fingerprint":fingerprint});
    let page = |s: &Session| s.check_design(&next).unwrap();
    let job = |s: &Session| {
        let mut job = s.design_check_job(&next).unwrap();
        while !job.step(7) {}
        json!(job.take_report().unwrap())
    };
    for report in [page(&s), job(&s)] {
        assert_eq!((report["fingerprint"].as_str(), report["stale"].clone()), (Some(fingerprint.as_str()), json!(false)), "{report}");
    }

    let revision = s.revision();
    s.execute(UNFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(s.revision(), revision, "removing pours keeps the revision");
    for report in [page(&s), job(&s)] {
        assert_ne!(report["fingerprint"].as_str(), Some(fingerprint.as_str()), "{report}");
        assert_eq!(report["stale"], true, "{report}");
    }
    s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(page(&s)["stale"], false, "the refilled pours give the first page's findings again");
    assert!(matches!(s.check_design(&json!({"fingerprint":"XYZ"})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(s.execute(CHECK_DESIGN, &json!({"fingerprint":7})), Err(CommandError::InvalidParams(_))));
}

/// Page fields outside their integer ranges, malformed cursors and an offset given with a
/// cursor are refused by the shared command path and by a
/// direct check, before any checking work; rule overrides still combine with a valid page.
#[test]
fn invalid_report_pages_are_refused_as_invalid_params() {
    let mut s = routed_fixture();
    let next = s.check_design(&json!({"limit":1})).unwrap()["next"].clone();
    assert!(next.is_string(), "the fixture needs a second page");
    for params in [
        json!({"limit":0}),
        json!({"limit":MAX_LISTED + 1}),
        json!({"limit":1.5}),
        json!({"limit":"2"}),
        json!({"limit":null}),
        json!({"offset":-1}),
        json!({"offset":0.5}),
        json!({"offset":MAX_PAGE_OFFSET + 1}),
        json!({"offset":"1"}),
        json!({"after":"!!"}),
        json!({"after":""}),
        json!({"after":7}),
        json!({"after":"W10"}),
        json!({"offset":0,"after":next}),
    ] {
        assert!(matches!(s.execute(CHECK_DESIGN, &params), Err(CommandError::InvalidParams(_))), "{params}");
        assert!(matches!(s.check_design(&params), Err(CommandError::InvalidParams(_))), "{params}");
        assert!(matches!(s.design_check_job(&params), Err(CommandError::InvalidParams(_))), "{params}");
    }
    let page = s.check_design(&json!({"clearance_nm":300_000,"offset":0,"limit":1})).unwrap();
    assert_eq!(page["rules"]["clearance_nm"], 300_000);
    assert_eq!(page["violations"].as_array().unwrap().len(), 1);
}

/// A placed board whose connectivity was never accepted cannot list its unrouted connections.
/// The check and the resumable job both say so with one `unconnected_unavailable` finding
/// instead of reporting a board with nothing unrouted. Accepting the connectivity replaces
/// that finding with one `unconnected` finding per airwire.
#[test]
fn unaccepted_connectivity_is_reported_as_not_checked() {
    let mut s = crate::board::ratsnest::tests::fixture();
    outline(&mut s);
    assert_eq!(view(&s).ratsnest().unwrap_err(), "board has no accepted connectivity");
    let board = view(&s).target;
    let job = |s: &Session| {
        let mut job = s.design_check_job(&json!({"board":board.board})).unwrap();
        while !job.step(7) {}
        json!(job.take_report().unwrap())
    };
    for report in [s.check_design(&json!({})).unwrap(), job(&s)] {
        assert_eq!(report["counts"]["unconnected_unavailable"], 1, "{}", report["counts"]);
        assert_eq!(report["counts"]["unconnected"], serde_json::Value::Null);
        let finding = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "unconnected_unavailable").unwrap();
        assert_eq!(finding["message"], "Unrouted connections were not checked: board has no accepted connectivity");
    }
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let airwires = view(&s).ratsnest().unwrap().lines.len();
    assert!(airwires > 0);
    for report in [s.check_design(&json!({})).unwrap(), job(&s)] {
        assert_eq!(report["counts"]["unconnected"], airwires, "{}", report["counts"]);
        assert_eq!(report["counts"]["unconnected_unavailable"], serde_json::Value::Null);
    }
}
