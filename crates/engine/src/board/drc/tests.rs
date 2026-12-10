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
