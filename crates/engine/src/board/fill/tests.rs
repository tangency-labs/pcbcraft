use super::*;
use crate::{
    CommandError, Session,
    board::{
        arc::Direction,
        drawing::{ADD_DRAWING, DrawingArc, SET_DRAWING},
        drc::Kind::ZoneFillUnavailable,
        setup::LayerPurpose,
        track::tests::{copper_layers, routed_fixture, view},
        zones::{ADD_ZONE, Options},
    },
};
use serde_json::json;

mod retained;

#[test]
fn pour_center_avoids_concavities_holes_and_removed_copper() {
    let session = fixture(Connection::Solid, 0);
    let mut zone = view(&session).zones()[0].clone();
    let mm = |[x, y]: [i64; 2]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 };
    zone.points = [[0, 0], [40, 0], [40, 4], [4, 4], [4, 40], [0, 40]].map(mm).to_vec();
    zone.holes.clear();
    let target = pour_center(&zone, None).unwrap();
    assert!(target.x_nm < 4_000_000 || target.y_nm < 4_000_000);
    assert_eq!(zone_material(&zone).unwrap().contains([target.x_nm, target.y_nm]).unwrap(), Some(true));

    zone.points = [[0, 0], [40, 0], [40, 40], [0, 40]].map(mm).to_vec();
    assert_eq!(pour_center(&zone, None), Some(mm([20, 20])));
    zone.holes.push([[15, 15], [25, 15], [25, 25], [15, 25]].map(mm).to_vec());
    let target = pour_center(&zone, None).unwrap();
    assert_eq!(zone_material(&zone).unwrap().contains([target.x_nm, target.y_nm]).unwrap(), Some(true));

    let region = Regions::circle([5_000_000, 5_000_000], 2_000_000).unwrap();
    let mesh = region.display_mesh(5_000).unwrap();
    let fill = ZoneFill {
        id: zone.id,
        net: zone.net,
        layer: zone.layers[0],
        islands: vec![Island { region, mesh, contacts: vec![] }],
        dropped: 0,
        removed: vec![],
        edge_clearance_nm: 0,
        clearance_nm: 0,
    };
    let target = pour_center(&zone, Some(&fill)).unwrap();
    assert_eq!(fill.islands[0].region.contains([target.x_nm, target.y_nm]).unwrap(), Some(true));
}

#[test]
fn resolved_copper_keeps_the_ring_hole_when_filling_and_checking_island_contacts() {
    let material = Arc::new(Regions::circular_ring([0, 0], 2_000_000.0, 500_000.0).unwrap());
    let at = Point { x_nm: 0, y_nm: 0 };
    let object = Object {
        name: "ring pad".into(),
        kind: ObjectKind::Pad,
        contour: Contour::from_regions(material.clone(), at),
        at,
        layers: Vec::new(),
        intended_nets: Vec::new(),
        island: 0,
        net: None,
        mechanical: false,
        local_clearance_nm: 0,
    };
    assert_eq!(region(&object.contour, 0).unwrap(), *material);
    let keepout = Keepout::physical(&object.contour, 200_000, &Memo::default()).unwrap();
    assert_eq!(keepout.region.contains([0, 0]).unwrap(), Some(false));
    assert_eq!(keepout.region.contains([1_400_000, 0]).unwrap(), Some(true));
    assert_eq!(keepout.region.contains([2_600_000, 0]).unwrap(), Some(true));

    let hole_island = Regions::circle([0, 0], 1_000_000).unwrap();
    let contacting_island = Regions::circle([2_000_000, 0], 1_000_000).unwrap();
    assert!(!island_contacts_copper(&hole_island, &object).unwrap());
    assert!(island_contacts_copper(&contacting_island, &object).unwrap());
}

#[test]
fn headless_refill_and_status_are_revision_checked_derived_results() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let revision = s.revision();
    let native = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let pending = s.execute(super::INSPECT_FILL, &json!({"board":target.board})).unwrap();
    assert_eq!(pending["zone_fill"]["result"]["state"], "pending");
    let ready = s.execute(super::REFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");
    assert_eq!(ready["revision"], revision);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), native);
}

/// A multi-vertex outline with an inward arc fills, but never across the notch: no copper comes
/// within the board-edge clearance of the exact semicircle, whose ends touch the board's sides.
#[test]
fn curved_outer_outline_fills_clear_of_the_notch() {
    let mut s = fixture(Connection::Solid, 0);
    let outline = view(&s).drawings().into_iter().find(|d| d.closed).unwrap();
    let center = Point { x_nm: 10_000_000, y_nm: -5_000_000 };
    let arcs = [DrawingArc { edge: 0, center, direction: Direction::Counterclockwise }];
    s.apply(SET_DRAWING, &json!({"drawing":outline.id,"points":outline.points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    let islands = assert_curved_outline_fills(&mut s);
    let edge = view(&s).effective_rules().values.edge_clearance_nm;
    // The notch is a semicircle of radius 15 mm reaching down to y = 10 mm.
    assert_clear_of_disc(&islands, center, 15_000_000 + edge);
    let below_notch = [10_000_000, 10_000_000 + edge + 50_000];
    assert!(islands.iter().any(|island| island.region.contains(below_notch).unwrap() == Some(true)));
}

/// A two-vertex circular cut-out is a void of the board: the pour keeps the board-edge clearance
/// from the exact circle and still reaches just beyond it.
#[test]
fn circular_cutout_is_a_void_with_edge_clearance() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let islands = assert_curved_outline_fills(&mut s);
    let edge = view(&s).effective_rules().values.edge_clearance_nm;
    let center = Point { x_nm: 10_000_000, y_nm: 15_000_000 };
    assert_clear_of_disc(&islands, center, 1_000_000 + edge);
    assert!(islands.iter().all(|island| island.region.contains([center.x_nm, center.y_nm]).unwrap() != Some(true)));
    let beside = [center.x_nm + 1_000_000 + edge + 50_000, center.y_nm];
    assert!(islands.iter().any(|island| island.region.contains(beside).unwrap() == Some(true)));
    let (board, chord_error_nm) = board_with_error(view(&s)).unwrap();
    assert_eq!(chord_error_nm, super::super::drc::curved_outline::OUTLINE_CHORD_ERROR_NM);
    assert_eq!(board.contains([center.x_nm, center.y_nm]).unwrap(), Some(false));
}

/// A round cut-out on the shipped sensor board pours at every board-edge rule, also below 1 µm
/// where the board stock keeps a 500 nm guard. The radii are the ones that left every pour
/// unavailable at this position. Each pour is ready, stays at least the rule from the exact
/// circle and still reaches the board beside it, and the design check and fabrication export
/// both accept it.
#[test]
fn round_cutout_pours_at_submicron_edge_rules() {
    const EXAMPLE: &[u8] = include_bytes!("../../../../../examples/sensor-node.pc");
    let center = Point { x_nm: 12_000_000, y_nm: -10_000_000 };
    let m3 = 1_600_000;
    let cases =
        [(m3, Some(0)), (m3, Some(2)), (m3, Some(500)), (m3, Some(999)), (m3, Some(1_000)), (m3, None), (1_500_000, Some(0)), (2_000_000, Some(0))];
    for (radius, rule) in cases {
        let mut s = Session::default();
        s.open_snapshot(crate::persistence::decode_packed(EXAMPLE).unwrap().project);
        let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = [Point { x_nm: center.x_nm + radius, ..center }, Point { x_nm: center.x_nm - radius, ..center }];
        let arcs = [0, 1].map(|edge| DrawingArc { edge, center, direction: Direction::Counterclockwise });
        s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
        if let Some(edge_clearance_nm) = rule {
            let rules = super::super::rules::Values { edge_clearance_nm, ..view(&s).effective_rules().values };
            s.apply(crate::SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
        }
        let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
        assert_eq!(ready["zone_fill"]["result"]["state"], "ready", "radius {radius}, rule {rule:?}");
        let v = view(&s);
        let edge = v.effective_rules().values.edge_clearance_nm;
        assert_eq!(edge, rule.unwrap_or(300_000));
        let report = v.check_design(v.effective_rules().values);
        assert!(report.violations.is_empty(), "radius {radius}, rule {rule:?}: {:?}", report.counts);
        let fill = v.filled_zones().unwrap().unwrap();
        let islands: Vec<_> = fill.zones.iter().flat_map(|zone| zone.islands.iter().cloned()).collect();
        assert_clear_of_disc(&islands, center, radius + edge);
        // The stock guard and the chord allowance cost under 2 µm beyond the rule.
        let beside = [center.x_nm + radius + edge + 2_000, center.y_nm];
        assert!(islands.iter().any(|island| island.region.contains(beside).unwrap() == Some(true)), "radius {radius}, rule {rule:?}");
        let exported = s.execute(crate::EXPORT_FABRICATION, &json!({})).unwrap();
        assert!(exported["fabrication"]["files"].as_array().is_some_and(|files| !files.is_empty()), "radius {radius}, rule {rule:?}");
    }
}

/// A narrow ligament between a round hole and the left straight edge still carries copper.
#[test]
fn narrow_copper_beside_a_curved_void() {
    let mut s = fixture(Connection::Solid, 0);
    let edge = view(&s).effective_rules().values.edge_clearance_nm;
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let center = Point { x_nm: -5_000_000 + 2 * edge + 50_000 + 1_000_000, y_nm: 15_000_000 };
    let points = [-1_000_000, 1_000_000].map(|dx| Point { x_nm: center.x_nm + dx, ..center });
    let arcs = [0, 1].map(|edge| DrawingArc { edge, center, direction: Direction::Clockwise });
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    let islands = assert_curved_outline_fills(&mut s);
    assert_clear_of_disc(&islands, center, 1_000_000 + edge);
    let midpoint = [-5_000_000 + edge + 25_000, center.y_nm];
    assert!(islands.iter().any(|island| island.region.contains(midpoint).unwrap() == Some(true)));
}

/// A shallow circular segment and its straight return still enclose a real cut-out.
#[test]
fn shallow_cutout_keeps_its_clearance() {
    let [a, b] = [Point { x_nm: 9_900_000, y_nm: 15_000_000 }, Point { x_nm: 10_100_000, y_nm: 15_000_000 }];
    assert_shallow_cutout_clearance(&[a, b]);
    assert_shallow_cutout_clearance(&[a, b, Point { x_nm: 10_000_000, y_nm: 15_000_000 }]);
    // The return crosses the single chord allowed by the error tolerance, but not the arc.
    assert_shallow_cutout_clearance(&[a, b, Point { x_nm: 10_030_000, y_nm: 15_000_100 }, Point { x_nm: 9_970_000, y_nm: 14_999_900 }]);
}

/// A subdivided or bent return must not lose the exclusion or prevent a pour.
fn assert_shallow_cutout_clearance(points: &[Point]) {
    let mut s = fixture(Connection::Solid, 0);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let center = Point { x_nm: 10_000_000, y_nm: 25_000_000 };
    let arcs = [DrawingArc { edge: 0, center, direction: Direction::Clockwise }];
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    let islands = assert_curved_outline_fills(&mut s);
    let edge = view(&s).effective_rules().values.edge_clearance_nm;
    // sqrt(10_000_000² + 100_000²) - 10_000_000 < 500 nm. The entire exact
    // segment lies in this box, so its clearance lies in the expanded box.
    let bounds = [[9_900_000, 14_999_500], [10_100_000, 14_999_500], [10_100_000, 15_000_100], [9_900_000, 15_000_100]];
    let forbidden = Regions::polygon(&bounds).unwrap().offset(edge).unwrap();
    for island in &islands {
        assert!(clip(&island.region, &forbidden, Operation::Intersection).unwrap().is_empty());
    }
    assert!(islands.iter().any(|island| island.region.contains([10_000_000, 15_050_000 + edge]).unwrap() == Some(true)));
}

/// A rounded-rectangle board fills up to its edge clearance from each exact corner arc and
/// straight edge, and never closer.
#[test]
fn rounded_rectangle_board_fills_with_edge_clearance_from_the_exact_corners() {
    let mut s = fixture(Connection::Solid, 0);
    round_outline_corners(&mut s);
    let islands = assert_curved_outline_fills(&mut s);
    let edge = view(&s).effective_rules().values.edge_clearance_nm;
    // The authored board is its corner centres grown by 3 mm, so the copper may only lie in the
    // same centres grown by 3 mm less the edge clearance: exact arcs, not chords.
    let centres = CORNER_CENTRES.map(|corner| [corner.x_nm, corner.y_nm]);
    let allowed = Regions::rounded_core(&centres, (CORNER_RADIUS_NM - edge) as f64).unwrap();
    for island in &islands {
        assert!(clip(&island.region, &allowed, Operation::Difference).unwrap().is_empty());
    }
    // Copper reaches 50 µm past the clearance on each corner's diagonal and beside a straight edge.
    let reach = (CORNER_RADIUS_NM - edge - 50_000) as f64 / std::f64::consts::SQRT_2;
    let on_board = |at: [i64; 2]| islands.iter().any(|island| island.region.contains(at).unwrap() == Some(true));
    for (corner, [dx, dy]) in CORNER_CENTRES.iter().zip([[1., -1.], [1., 1.], [-1., 1.], [-1., -1.]]) {
        let at = [corner.x_nm + (dx * reach).round() as i64, corner.y_nm + (dy * reach).round() as i64];
        assert!(on_board(at), "copper near the corner at {corner:?}");
    }
    assert!(on_board([-5_000_000 + edge + 50_000, 15_000_000]));
    assert!(!on_board([-5_000_000 + edge, 15_000_000]));
}

/// Refilling a board with a curved outline and a curved cut-out gives the same copper every
/// time, natively and through the browser worker's transport.
#[test]
fn curved_outline_refill_is_deterministic_natively_and_in_the_worker() {
    let mut s = fixture(Connection::Solid, 0);
    round_outline_corners(&mut s);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let first = compute(view(&s)).unwrap();
    let second = compute(view(&s)).unwrap();
    assert!(!island_bytes(&first).is_empty());
    assert_eq!(island_bytes(&first), island_bytes(&second));
    assert_eq!(first.copper, second.copper);
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let request = job.worker_request().unwrap();
    let accepted = job.accept_worker_response(&super::worker::execute(&request)).unwrap().unwrap();
    assert_eq!(island_bytes(&accepted), island_bytes(&first));
    assert_eq!(accepted.copper, first.copper);
}

/// A pour that comes closer to a curved cut-out than a stricter board-edge rule allows is an
/// edge-clearance finding for that zone, while the authored rule passes and fill stays available.
#[test]
fn fill_closer_to_a_curved_cutout_than_the_rule_is_reported_by_drc() {
    use super::super::drc::Kind::EdgeClearance;

    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let zone = view(&s).zones()[0].id;
    // Keep the zone around the cut-out only, 2 mm from it, so no outer edge is near its copper.
    let points = [[7_000_000, 12_000_000], [13_000_000, 12_000_000], [13_000_000, 18_000_000], [7_000_000, 18_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"points":points,"expected_revision":s.revision()})).unwrap();
    assert_curved_outline_fills(&mut s);
    let v = view(&s);
    let zone_edge_findings = |report: &super::super::drc::Report| {
        report.violations.iter().filter(|finding| finding.kind == EdgeClearance && finding.items.first() == Some(&zone.to_string())).count()
    };
    let authored = v.check_design(v.effective_rules().values);
    assert_eq!(zone_edge_findings(&authored), 0, "{authored:#?}");
    let edge_clearance_nm = v.effective_rules().values.edge_clearance_nm + 100_000;
    let stricter = v.check_design(super::super::rules::Values { edge_clearance_nm, ..v.effective_rules().values });
    assert_eq!(stricter.counts.get(&ZoneFillUnavailable), None, "{stricter:#?}");
    assert!(zone_edge_findings(&stricter) > 0, "{stricter:#?}");
}

/// Put a deliberately bad island tangent to the exact cut-out at (11 mm, 15 mm).
/// Even without a stricter rule, the zone check must report the contact.
#[test]
fn fill_touching_a_circular_cutout_is_an_edge_violation() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let v = view(&s);
    let mut fill = compute(v).unwrap();
    let zone = &mut Arc::make_mut(&mut fill).zones[0];
    zone.islands[0].region = Regions::circle([11_500_000, 15_000_000], 1_000_000).unwrap();
    let id = zone.id;
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(v).unwrap();
    let problems = diagnostics_for_fill(v, &geometry, v.effective_rules().values, &fill);
    assert!(problems.iter().any(|problem| problem.zone == id && problem.kind == ProblemKind::BoardEdge));
}

/// The exact minimum is legal. A chord-based check would reject the last two cases.
#[test]
fn circular_void_clearance_threshold() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let v = view(&s);
    let rules = v.effective_rules().values;
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(v).unwrap();
    let mut fill = compute(v).unwrap();
    for delta in [-1, 0, 1] {
        let x = 11_500_000 + rules.edge_clearance_nm + delta;
        Arc::make_mut(&mut fill).zones[0].islands[0].region = Regions::circle([x, 15_000_000], 1_000_000).unwrap();
        let findings = diagnostics_for_fill(v, &geometry, rules, &fill);
        assert_eq!(findings.iter().any(|p| p.kind == ProblemKind::BoardEdge), delta < 0, "{delta}: {findings:?}");
    }
}

/// Boundary vertices alone cannot distinguish a void from legal stock at zero clearance.
#[test]
fn zero_clearance_checks_the_interior_side_of_circular_contact() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let v = view(&s);
    let mut rules = v.effective_rules().values;
    rules.edge_clearance_nm = 0;
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(v).unwrap();
    let mut fill = compute(v).unwrap();
    let diamond = Regions::polygon(&[[11_000_000, 15_000_000], [10_000_000, 16_000_000], [9_000_000, 15_000_000], [10_000_000, 14_000_000]]).unwrap();
    let tangent = Regions::circle([11_500_000, 15_000_000], 1_000_000).unwrap();
    let disk = Regions::circle([10_000_000, 15_000_000], 4_000_000).unwrap();
    let hole = Regions::circle([10_000_000, 15_000_000], 2_000_000).unwrap();
    let ring = clip(&disk, &hole, Operation::Difference).unwrap();
    for (region, violation) in [(diamond, true), (tangent, false), (ring, false)] {
        Arc::make_mut(&mut fill).zones[0].islands[0].region = region;
        let findings = diagnostics_for_fill(v, &geometry, rules, &fill);
        assert!(!findings.iter().any(|p| p.kind == ProblemKind::Unavailable), "{findings:?}");
        assert_eq!(findings.iter().any(|p| p.kind == ProblemKind::BoardEdge), violation, "{findings:?}");
    }
}

/// No edge intersection is needed to put an entire island on the wrong side.
#[test]
fn copper_inside_a_circular_void_is_not_board_material() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Outline);
    let v = view(&s);
    let outline = v.outline_edges();
    for center in [[10_000_000, 15_000_000], [30_000_000, 15_000_000]] {
        let island = Regions::circle(center, 100_000).unwrap();
        assert!(!outline.clears_copper(&island, 0).unwrap());
        assert!(!outline.clears_copper(&island, v.effective_rules().values.edge_clearance_nm).unwrap());
    }
}

/// Separate cases so test runners can report timings even without captured output.
#[test]
fn large_board_refill_square_single() {
    large_board_refill(false, 1);
}

#[test]
fn large_board_refill_square_multilayer() {
    large_board_refill(false, 2);
}

#[test]
fn large_board_refill_circle_single() {
    large_board_refill(true, 1);
}

#[test]
fn large_board_refill_circle_multilayer() {
    large_board_refill(true, 2);
}

/// Compare complete refills at the same board extents, including exact validation.
fn large_board_refill(curved: bool, count: usize) {
    let mut s = fixture(Connection::Solid, 0);
    let drawing = view(&s).drawings().into_iter().find(|d| d.closed).unwrap().id;
    let zone = view(&s).zones()[0].id;
    let r = 100_000_000;
    let square = [[-r, -r], [r, -r], [r, r], [-r, r]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let ends = [Point { x_nm: r, y_nm: 0 }, Point { x_nm: -r, y_nm: 0 }];
    let points = if curved { ends.as_slice() } else { square.as_slice() };
    let arcs: Vec<_> = (0..if curved { 2 } else { 0 })
        .map(|edge| DrawingArc { edge, center: Point { x_nm: 0, y_nm: 0 }, direction: Direction::Clockwise })
        .collect();
    s.apply(SET_DRAWING, &json!({"drawing":drawing,"points":points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    let layers = &copper_layers(&s)[..count];
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"points":square,"layers":layers,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let edges = board_with_error(v).unwrap().0.boundary_edge_count().unwrap();
    assert_eq!(edges, if curved { 704 } else { 4 });
    let exact = board_region(v).unwrap().boundaries().unwrap();
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].outer.len(), if curved { 2 } else { 4 });
    let first = compute(v).unwrap();
    assert_eq!(first.zones.len(), count);
    let limit = r - v.effective_rules().values.edge_clearance_nm;
    let allowed = if curved {
        Regions::circle([0, 0], 2 * limit).unwrap()
    } else {
        Regions::polygon(&[[-limit, -limit], [limit, -limit], [limit, limit], [-limit, limit]]).unwrap()
    };
    for zone in &first.zones {
        assert!(!zone.islands.is_empty());
        for island in &zone.islands {
            assert!(clip(&island.region, &allowed, Operation::Difference).unwrap().is_empty());
        }
    }
    let start = std::time::Instant::now();
    let second = compute(v).unwrap();
    eprintln!("200 mm refill (circle={curved}, layers={count}, edges={edges}): {:?}", start.elapsed());
    assert_eq!(island_bytes(&first), island_bytes(&second));
}

/// A curved outline that needs more flattened points than the board allows leaves fill
/// unavailable with the reason, rather than a coarser pour.
#[test]
fn curved_outline_past_the_point_budget_leaves_fill_unavailable() {
    let mut s = fixture(Connection::Solid, 0);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    // Two concentric circles around the board: an outer edge at 950 mm and a cut-out at 900 mm,
    // so the fixture's square is board again. Together they need over 4,200 chord points.
    for radius in [950_000_000, 900_000_000] {
        let points = [Point { x_nm: -radius, y_nm: 0 }, Point { x_nm: radius, y_nm: 0 }];
        let arcs = [0, 1].map(|edge| DrawingArc { edge, center: Point { x_nm: 0, y_nm: 0 }, direction: Direction::Clockwise });
        s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
    }
    assert_fill_unavailable(&mut s, "needs more than 4096 points");
}

/// Overlapping straight outlines that union into one board keep pouring cleanly when a separate
/// curved cut-out is added, while outer edges and the curved cut-out stay enforced. Gerber pour
/// export refuses the crossing profile loops so Manufacturing never receives an uncheckable
/// curved-pour package.
#[test]
fn overlapping_straight_outlines_with_curved_cutout_pour_and_refuse_crossing_export() {
    let mut s = fixture(Connection::Solid, 0);
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let first_outline = view(&s).drawings().into_iter().find(|drawing| drawing.closed).unwrap().id;
    let rect = |x0: i64, y0: i64, x1: i64, y1: i64| [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    // Rectangles [0,0]-[20,20] mm and [10,0]-[30,20] mm union to [0,0]-[30,20] mm.
    s.apply(
        SET_DRAWING,
        &json!({"drawing":first_outline,"points":rect(0, 0, 20_000_000, 20_000_000),"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_DRAWING,
        &json!({"layer":outline_layer,"points":rect(10_000_000, 0, 30_000_000, 20_000_000),"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
    // Separate circular cut-out at (5 mm, 5 mm), radius 1 mm.
    let circle_pts = [Point { x_nm: 4_000_000, y_nm: 5_000_000 }, Point { x_nm: 6_000_000, y_nm: 5_000_000 }];
    let circle_arcs = [0, 1].map(|edge| DrawingArc { edge, center: Point { x_nm: 5_000_000, y_nm: 5_000_000 }, direction: Direction::Clockwise });
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":circle_pts,"closed":true,"arcs":circle_arcs,"expected_revision":s.revision()}))
        .unwrap();
    // Zone [19,9]-[21,11] mm crosses the internal rectangle edge x = 20 mm; retain floating islands.
    let zone = view(&s).zones()[0].id;
    let options = Options { remove_unconnected_islands: false, ..view(&s).zones()[0].options };
    s.apply(
        super::super::zones::SET_ZONE,
        &json!({"zone":zone,"points":rect(19_000_000, 9_000_000, 21_000_000, 11_000_000),"options":options,"expected_revision":s.revision()}),
    )
    .unwrap();

    let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready", "{ready:#}");
    let v = view(&s);
    let fill = v.filled_zones().unwrap().unwrap();
    assert!(!fill.zones[0].islands.is_empty());
    assert!(
        fill.zones[0].islands.iter().any(|island| island.region.contains([20_000_000, 10_000_000]).unwrap() == Some(true)),
        "copper must span the internal unioned edge at x = 20 mm"
    );
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(v).unwrap();
    let problems = diagnostics_for_fill(v, &geometry, v.effective_rules().values, &fill);
    assert!(
        problems.iter().all(|p| !matches!(p.kind, ProblemKind::BoardEdge | ProblemKind::Unavailable)),
        "unexpected board-edge or unavailable problems: {problems:?}"
    );
    let report = v.check_design(v.effective_rules().values);
    assert!(
        report.violations.iter().any(|violation| violation.kind == super::super::drc::Kind::AmbiguousOutline),
        "DRC still reports ambiguous_outline for meeting closed outlines"
    );
    let error = v.fabrication().expect_err("Gerber export must refuse crossing profile loops on a poured curved board");
    assert!(error.contains("meet or cross") && error.contains("Profile"), "{error}");
}

/// Overlapping curved outlines also validate against their resolved union boundary during fill
/// and DRC while Gerber pour export refuses the crossing profile loops cleanly.
#[test]
fn overlapping_curved_outlines_pour_across_internal_arc() {
    let mut s = fixture(Connection::Solid, 0);
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let first_outline = view(&s).drawings().into_iter().find(|drawing| drawing.closed).unwrap().id;
    let r = 10_000_000;
    let circle_pts = |cx: i64| [Point { x_nm: cx - r, y_nm: 0 }, Point { x_nm: cx + r, y_nm: 0 }];
    let circle_arcs = |cx: i64| [0, 1].map(|edge| DrawingArc { edge, center: Point { x_nm: cx, y_nm: 0 }, direction: Direction::Clockwise });
    s.apply(
        SET_DRAWING,
        &json!({"drawing":first_outline,"points":circle_pts(0),"closed":true,"arcs":circle_arcs(0),"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_DRAWING,
        &json!({"layer":outline_layer,"points":circle_pts(10_000_000),"closed":true,"arcs":circle_arcs(10_000_000),"expected_revision":s.revision()}),
    )
    .unwrap();
    let zone = view(&s).zones()[0].id;
    let options = Options { remove_unconnected_islands: false, ..view(&s).zones()[0].options };
    let strip = [[-1_000_000, -1_000_000], [11_000_000, -1_000_000], [11_000_000, 1_000_000], [-1_000_000, 1_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"points":strip,"options":options,"expected_revision":s.revision()})).unwrap();

    let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready", "{ready:#}");
    let v = view(&s);
    let fill = v.filled_zones().unwrap().unwrap();
    assert!(fill.zones[0].islands.iter().any(|island| island.region.contains([0, 0]).unwrap() == Some(true)));
    assert!(fill.zones[0].islands.iter().any(|island| island.region.contains([10_000_000, 0]).unwrap() == Some(true)));
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(v).unwrap();
    let problems = diagnostics_for_fill(v, &geometry, v.effective_rules().values, &fill);
    assert!(problems.iter().all(|p| !matches!(p.kind, ProblemKind::BoardEdge | ProblemKind::Unavailable)), "{problems:?}");
    let error = v.fabrication().expect_err("Gerber export must refuse crossing curved profile loops");
    assert!(error.contains("meet or cross") && error.contains("Profile"), "{error}");
}

/// An open Board Outline path inside a closed board keeps the board-edge clearance in zone fill,
/// DRC diagnostics and Gerber pour export on both curved and straight boards, while `Outline.gbr`
/// still omits open paths.
#[test]
fn open_outline_path_keeps_clearance_in_fill_drc_and_export() {
    for curved_board in [false, true] {
        let mut s = fixture(Connection::Solid, 0);
        if curved_board {
            round_outline_corners(&mut s);
        }
        let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        // Open straight Board Outline path at x = 15 mm, y in [10, 14] mm and an open circular-arc
        // Board Outline path centered at (15, 24) mm, radius 2 mm (y in [22, 24] mm on Y-down).
        let open_line = [Point { x_nm: 15_000_000, y_nm: 10_000_000 }, Point { x_nm: 15_000_000, y_nm: 14_000_000 }];
        s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":open_line,"closed":false,"expected_revision":s.revision()})).unwrap();
        let open_arc_pts = [Point { x_nm: 13_000_000, y_nm: 24_000_000 }, Point { x_nm: 17_000_000, y_nm: 24_000_000 }];
        let open_arc = [DrawingArc { edge: 0, center: Point { x_nm: 15_000_000, y_nm: 24_000_000 }, direction: Direction::Clockwise }];
        s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":open_arc_pts,"closed":false,"arcs":open_arc,"expected_revision":s.revision()}))
            .unwrap();

        let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
        assert_eq!(ready["zone_fill"]["result"]["state"], "ready", "curved={curved_board}: {ready:#}");
        let v = view(&s);
        let fill = v.filled_zones().unwrap().unwrap();
        let clearance = v.effective_rules().values.edge_clearance_nm;
        assert!(!fill.zones[0].islands.is_empty());
        // Valid poured copper keeps clear of both open paths and passes DRC and Gerber export.
        for island in &fill.zones[0].islands {
            assert!(
                v.outline_edges().clears_open_edges(&island.region, clearance).unwrap(),
                "curved={curved_board}: fill island must keep edge clearance from open outline paths"
            );
            assert_eq!(island.region.contains([15_000_000, 12_000_000]).unwrap(), Some(false));
            assert_eq!(island.region.contains([15_000_000, 22_000_000]).unwrap(), Some(false));
        }
        let (geometry, _, _) = BoardGeometry::try_with_physical_islands(v).unwrap();
        let problems = diagnostics_for_fill(v, &geometry, v.effective_rules().values, &fill);
        assert!(problems.iter().all(|p| p.kind != ProblemKind::BoardEdge), "curved={curved_board}: {problems:?}");
        let fabrication = v.fabrication().expect("valid fill with open outline paths must export");
        let profile = fabrication.files.iter().find(|file| file.name.ends_with("-Outline.gbr")).unwrap();
        assert_eq!(
            profile.contents.lines().filter(|line| line.ends_with("D02*")).count(),
            1,
            "curved={curved_board}: Outline.gbr must plot only the closed board contour"
        );

        // Tampering an island to cross or sit 1 nm inside the open-path clearance (straight or arc)
        // must fail DRC diagnostics on both curved and straight boards, while exact clearance passes.
        let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
        for (region, violates) in [
            (rect(14_000_000, 11_000_000, 16_000_000, 13_000_000), true),
            (rect(15_000_000 + clearance - 1, 11_000_000, 17_000_000, 13_000_000), true),
            (rect(15_000_000 + clearance, 11_000_000, 17_000_000, 13_000_000), false),
            (rect(14_500_000, 20_000_000, 15_500_000, 22_000_000 - clearance + 1), true),
            (rect(14_500_000, 20_000_000, 15_500_000, 22_000_000 - clearance), false),
        ] {
            let mut tampered = (*fill).clone();
            tampered.zones.truncate(1);
            tampered.zones[0].islands.truncate(1);
            tampered.zones[0].islands[0].region = region;
            let findings = diagnostics_for_fill(v, &geometry, v.effective_rules().values, &tampered);
            assert_eq!(
                findings.iter().any(|p| p.kind == ProblemKind::BoardEdge),
                violates,
                "curved={curved_board}, violates={violates}: {findings:?}"
            );
        }
    }
}

/// Even a closed curved drawing on a different layer is not a fill boundary.
#[test]
fn curved_silkscreen_does_not_block_zone_fill() {
    let mut s = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut s, LayerPurpose::Silkscreen);
    let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");
    let fill = view(&s).filled_zones().unwrap().unwrap();
    assert_eq!(fill.zones.len(), 1);
    assert!(!fill.zones[0].islands.is_empty());
}

/// A mechanical circle and arc over copper, a zone and the board edge change no fabrication file,
/// design check result, board bounds or zone fill.
#[test]
fn mechanical_curves_change_no_edge_check_fill_or_fabrication_file() {
    let mut s = fixture(Connection::Solid, 0);
    let layer = uuid::Uuid::from_u128(0x6d65_6368);
    let mut setup = json!(s.project().unwrap().board_setup().unwrap());
    setup["layers"].as_array_mut().unwrap().push(json!({"id":layer,"name":"Mechanical 1","purpose":"mechanical"}));
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    let results = |s: &mut Session| {
        let islands = assert_curved_outline_fills(s);
        let v = view(s);
        let report = json!(v.check_design(v.effective_rules().values));
        (format!("{islands:?}"), report, v.outline_bounds(), v.fabrication_outputs().unwrap())
    };
    let before = results(&mut s);
    // The board spans x -5..25 mm and y -5..35 mm; both shapes cross its right edge.
    let p = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let (center, clockwise) = (p(20, 10), Direction::Clockwise);
    for (points, closed) in [([p(30, 10), p(10, 10)], true), ([p(28, 10), p(20, 18)], false)] {
        let arcs: Vec<_> = (0..if closed { 2 } else { 1 }).map(|edge| DrawingArc { edge, center, direction: clockwise }).collect();
        let params = json!({"layer":layer,"points":points,"closed":closed,"stroke_nm":250_000,"arcs":arcs,"expected_revision":s.revision()});
        s.apply(ADD_DRAWING, &params).unwrap();
        let after = results(&mut s);
        assert_eq!(after.0, before.0, "zone fill");
        assert_eq!(after.1, before.1, "design check");
        assert_eq!(after.2, before.2, "board bounds");
        assert_eq!(after.3, before.3, "fabrication files");
    }
}

/// Author the same closed circle on the selected layer to isolate layer purpose in fill.
pub(super) fn add_closed_curved_drawing(s: &mut Session, purpose: LayerPurpose) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == purpose).unwrap().id;
    let points = [Point { x_nm: 9_000_000, y_nm: 15_000_000 }, Point { x_nm: 11_000_000, y_nm: 15_000_000 }];
    let center = Point { x_nm: 10_000_000, y_nm: 15_000_000 };
    let arcs = [0, 1].map(|edge| DrawingArc { edge, center, direction: Direction::Clockwise });
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"stroke_nm":250_000,"arcs":arcs,"expected_revision":s.revision()}))
        .unwrap();
}

/// Assert that both the explicit pour and DRC surface a refusal containing `reason` without
/// publishing copper.
fn assert_fill_unavailable(s: &mut Session, reason: &str) {
    let error = s.execute(REFILL_ZONES, &json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(ref message) if message.contains(reason)), "{error:?}");
    let status = s.execute(INSPECT_FILL, &json!({})).unwrap();
    assert_eq!(status["zone_fill"]["result"]["state"], "unavailable");
    let v = view(s);
    let report = v.check_design(v.effective_rules().values);
    assert_eq!(report.counts.get(&ZoneFillUnavailable), Some(&1), "{report:#?}");
    assert!(report.violations.iter().any(|finding| finding.kind == ZoneFillUnavailable && finding.message.contains(reason)));
}

/// Pour through the shared command, then assert that the pour, its status and DRC all treat the
/// curved Board Outline as fillable. Returns the one zone's islands, which are never empty.
fn assert_curved_outline_fills(s: &mut Session) -> Vec<Island> {
    let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");
    let status = s.execute(INSPECT_FILL, &json!({})).unwrap();
    assert_eq!(status["zone_fill"]["result"]["state"], "ready");
    let v = view(s);
    let report = v.check_design(v.effective_rules().values);
    assert_eq!(report.counts.get(&ZoneFillUnavailable), None, "{report:#?}");
    let fill = v.filled_zones().unwrap().unwrap();
    assert_eq!(fill.zones.len(), 1);
    assert!(!fill.zones[0].islands.is_empty());
    fill.zones[0].islands.clone()
}

/// Assert that no island has copper closer than `radius_nm` to `center`, by the exact circle.
fn assert_clear_of_disc(islands: &[Island], center: Point, radius_nm: i64) {
    let disc = Regions::circle([center.x_nm, center.y_nm], 2 * radius_nm).unwrap();
    for island in islands {
        assert!(clip(&island.region, &disc, Operation::Intersection).unwrap().is_empty(), "copper within {radius_nm} nm of {center:?}");
    }
}

/// The radius of the corners [`round_outline_corners`] draws.
const CORNER_RADIUS_NM: i64 = 3_000_000;

/// The centres of the rounded corners, clockwise from the top right on the Y-down board.
const CORNER_CENTRES: [Point; 4] = [
    Point { x_nm: 22_000_000, y_nm: -2_000_000 },
    Point { x_nm: 22_000_000, y_nm: 32_000_000 },
    Point { x_nm: -2_000_000, y_nm: 32_000_000 },
    Point { x_nm: -2_000_000, y_nm: -2_000_000 },
];

/// Replace the fixture's square Board Outline with the same square, its corners rounded to
/// [`CORNER_RADIUS_NM`] about [`CORNER_CENTRES`].
fn round_outline_corners(s: &mut Session) {
    // Drawings are sorted by UUID. In two_islands the separate right outline can come first.
    let corner = Point { x_nm: -5_000_000, y_nm: -5_000_000 };
    let outline = view(s).drawings().into_iter().find(|d| d.closed && d.points.contains(&corner)).unwrap();
    let points = [
        [-2_000_000, -5_000_000],
        [22_000_000, -5_000_000],
        [25_000_000, -2_000_000],
        [25_000_000, 32_000_000],
        [22_000_000, 35_000_000],
        [-2_000_000, 35_000_000],
        [-5_000_000, 32_000_000],
        [-5_000_000, -2_000_000],
    ]
    .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let arcs: Vec<_> =
        [1, 3, 5, 7].into_iter().zip(CORNER_CENTRES).map(|(edge, center)| DrawingArc { edge, center, direction: Direction::Clockwise }).collect();
    s.apply(SET_DRAWING, &json!({"drawing":outline.id,"points":points,"closed":true,"arcs":arcs,"expected_revision":s.revision()})).unwrap();
}

/// Every island's planar material in worker transport bytes, zone by zone.
fn island_bytes(fill: &Fill) -> Vec<Vec<u8>> {
    fill.zones.iter().flat_map(|zone| &zone.islands).map(|island| island.region.worker_bytes().unwrap()).collect()
}

/// Read-only observations capture authority even without material. A ready observation retains
/// its result, but cannot authorize publication after a repour or unfill at the same revision.
#[test]
fn fill_observation_captures_authority_and_stamps_completed_slots() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let revision = s.revision();
    let (pending_authority, pending) = view(&s).observe_zone_fill();
    assert!(matches!(pending, FillObservation::Pending));
    let job = s.prepare_zone_fill(target, false).unwrap();
    assert!(s.fail_zone_fill(job.source(), "Worker could not load".into()));
    let (failed_authority, failure) = view(&s).observe_zone_fill();
    let FillObservation::Failed { stamp: failed_stamp, message } = failure else { panic!("Expected failed fill") };
    assert_eq!(message, "Worker could not load");
    assert!(Arc::ptr_eq(&pending_authority, &failed_authority));
    assert!(view(&s).project().fill_source_current(target, &failed_authority, Some(&failed_stamp)));

    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let (authority, ready) = view(&s).observe_zone_fill();
    let FillObservation::Ready { stamp, fill } = ready else { panic!("Expected completed fill") };
    assert!(Arc::ptr_eq(&fill, &view(&s).filled_zones().unwrap().unwrap()));
    assert!(view(&s).project().fill_source_current(target, &authority, Some(&stamp)));
    assert!(!view(&s).project().fill_source_current(target, &failed_authority, None));

    let mut replacement = s.prepare_zone_fill(target, true).unwrap();
    let (replacement_authority, pending) = view(&s).observe_zone_fill();
    assert!(matches!(pending, FillObservation::Pending));
    assert!(!view(&s).project().fill_source_current(target, &authority, None));
    assert!(!view(&s).project().fill_source_current(target, &replacement_authority, Some(&stamp)));
    assert!(replacement.step(1));
    let (completed_authority, ready) = view(&s).observe_zone_fill();
    assert!(matches!(ready, FillObservation::Ready { .. }));
    assert!(Arc::ptr_eq(&replacement_authority, &completed_authority));

    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    let (unfilled_authority, suppressed) = view(&s).observe_zone_fill();
    assert!(matches!(suppressed, FillObservation::Suppressed));
    assert!(!Arc::ptr_eq(&unfilled_authority, &completed_authority));
    assert_eq!(s.revision(), revision);
}

/// v1 transport preserves existing material and connectivity without exporting implicit groups.
#[test]
fn browser_worker_uses_the_native_source_codec_and_rejects_foreign_results() {
    let s = fixture(Connection::Solid, 0);
    let mut job = s.prepare_zone_fill(view(&s).target, false).unwrap();
    let request = job.worker_request().unwrap();
    let mut completed = Vec::new();
    let response = super::worker::execute_reporting(&request, &mut |count| completed.push(count));
    assert_eq!(completed, vec![1]);
    let filled = job.accept_worker_response(&response).unwrap().unwrap();
    assert!(!filled.zones[0].islands.is_empty());
    assert_eq!(filled.island_component(0, 0), None, "legacy browser preview inputs stay unchanged");
    assert!(filled.connectivity().eq(compute(view(&s)).unwrap().connectivity()));
    assert!(view(&s).ratsnest_with_copper(&filled.copper).unwrap().lines.len() < 3);
    let mut wrong: serde_json::Value = serde_json::from_str(&response).unwrap();
    wrong["source"] = json!("another immutable source");
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let _ = job.worker_request().unwrap();
    assert!(job.accept_worker_response(&wrong.to_string()).is_err());
    assert!(view(&s).filled_zones().is_none());
}

/// Native progress advances during the evaluation. Canceling from a progress callback
/// leaves the runtime slot empty and keeps authored bytes untouched.
#[test]
fn fill_job_reports_completed_zones_before_publishing() {
    let mut s = fixture(Connection::Solid, 0);
    let (target, points) = {
        let view = view(&s);
        let geometry = BoardGeometry::new(view);
        let pad = obstacles(view, &geometry).unwrap().into_iter().find(|o| o.pad && o.net == Some(view.zones()[0].net)).unwrap();
        (view.net_class_target_for_copper(&pad.object.name).unwrap().unwrap(), view.zones()[0].points.clone())
    };
    let layer = copper_layers(&s)[1];
    s.apply(ADD_ZONE, &json!({"target":target,"layer":layer,"points":points,"expected_revision":s.revision()})).unwrap();
    let board = view(&s).target;
    let mut job = s.prepare_zone_fill(board, false).unwrap();
    assert_eq!((job.progress().completed, job.progress().total), (0, 2));
    let cancel = job.cancellation();
    let mut progress = Vec::new();
    assert!(job.step_reporting(1, &mut |p| {
        progress.push((p.completed, p.total));
        cancel.store(true, std::sync::atomic::Ordering::Release);
    }));
    assert_eq!(progress, vec![(1, 2)]);
    assert!(job.take_result().unwrap().is_none());
    assert!(view(&s).filled_zones().is_none());

    let mut retry = s.prepare_zone_fill(board, false).unwrap();
    progress.clear();
    assert!(retry.step_reporting(1, &mut |p| progress.push((p.completed, p.total))));
    assert_eq!(progress, vec![(1, 2), (2, 2)]);
    assert_eq!(retry.take_result().unwrap().unwrap().zones.len(), 2);
}

#[test]
fn drc_uses_current_fill_and_stricter_diagnostics_do_not_replace_it() {
    let s = fixture(Connection::Solid, 0);
    let v = view(&s);
    let normal = v.check_design(v.effective_rules().values);
    assert_eq!(normal.counts.get(&super::super::drc::Kind::ZoneFillUnavailable).copied().unwrap_or(0), 0, "{normal:#?}");
    let before = v.filled_zones().unwrap().unwrap();
    let stricter = v.check_design(super::super::rules::Values { clearance_nm: 500_000, ..v.effective_rules().values });
    assert!(stricter.counts.get(&super::super::drc::Kind::Clearance).copied().unwrap_or(0) > 0);
    assert!(Arc::ptr_eq(&before, &v.filled_zones().unwrap().unwrap()));
}

/// Checks that cold zoned DRC forwards the worker budget and warm DRC reuses the cached fill.
#[test]
fn cold_zoned_drc_honors_requested_workers_and_reuses_fill() {
    for workers in [1, 4] {
        let session = fixture(Connection::Solid, 0);
        let view = view(&session);
        assert!(view.filled_zones().is_none(), "fixture must start with a cold fill cache");
        super::FILL_WORKER_REQUEST.with(|last| last.set(None));
        let rules = view.effective_rules().values;
        let cold = view.check_design_with_workers(rules, workers);
        assert_eq!(super::FILL_WORKER_REQUEST.with(std::cell::Cell::get), Some(workers));
        let fill = view.filled_zones().unwrap().unwrap();
        assert!(!fill.zones.is_empty());
        super::FILL_WORKER_REQUEST.with(|last| last.set(None));
        let warm = view.check_design_with_workers(rules, 1);
        assert_eq!(super::FILL_WORKER_REQUEST.with(std::cell::Cell::get), None);
        assert!(Arc::ptr_eq(&fill, &view.filled_zones().unwrap().unwrap()));
        assert_eq!(serde_json::to_value(cold).unwrap(), serde_json::to_value(warm).unwrap());
    }
}

/// Cold fill payloads produced with 1 vs multiple workers encode identical comparison bytes,
/// including removed islands, contacts and copper connectivity, and diverge when fill changes.
#[test]
fn cold_fill_comparison_bytes_match_across_worker_counts() {
    use crate::persistence::{decode_packed, encode_packed};

    let mut session = two_islands(true);
    let target = view(&session).target;
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let cold_fill = |workers: usize| {
        let project = decode_packed(&packed).unwrap().project;
        let board = project.board_view(target).unwrap();
        assert!(board.filled_zones().is_none(), "decoded project must start with a cold fill cache");
        super::FILL_WORKER_REQUEST.with(|last| last.set(None));
        let fill = board.fill_for_check_with_workers(workers).unwrap();
        assert_eq!(super::FILL_WORKER_REQUEST.with(std::cell::Cell::get), Some(workers));
        fill
    };
    let single = cold_fill(1);
    assert_eq!(single.zones[0].islands.len(), 1);
    assert_eq!(single.zones[0].dropped, 1);
    let single_bytes = single.comparison_bytes().unwrap();
    assert!(!single_bytes.is_empty());
    for workers in [2, 4] {
        let multi = cold_fill(workers);
        assert_eq!(multi.comparison_bytes().unwrap(), single_bytes, "fill comparison bytes diverged for workers={workers}");
    }

    let zone = view(&session).zones()[0].clone();
    let options = Options { remove_unconnected_islands: false, ..zone.options };
    session.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":session.revision()})).unwrap();
    let kept = view(&session).fill_for_check_with_workers(1).unwrap();
    assert_eq!(kept.zones[0].islands.len(), 2);
    assert_ne!(kept.comparison_bytes().unwrap(), single_bytes);
}

/// Peer zones stay strictly sequential on the calling thread when `workers == 1` (both in
/// direct cold fill and cold zoned DRC), avoid nested worker multiplication when peers run
/// in parallel, and produce identical comparison bytes and DRC JSON across worker counts.
#[test]
fn peer_zones_cold_fill_honors_worker_budget_and_matches_bytes() {
    use crate::persistence::{decode_packed, encode_packed};

    let mut session = fixture(Connection::Solid, 0);
    let (target, layer, net) = {
        let v = view(&session);
        (v.target, v.zones()[0].layers[0], v.zones()[0].net)
    };
    let other = obstacles(view(&session), &BoardGeometry::new(view(&session)))
        .unwrap()
        .into_iter()
        .find(|o| o.pad && o.net.is_some() && o.net != Some(net))
        .unwrap();
    let other_target = view(&session).net_class_target_for_copper(&other.object.name).unwrap().unwrap();
    let points =
        [[8_000_000, 5_000_000], [16_000_000, 5_000_000], [16_000_000, 15_000_000], [8_000_000, 15_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { connection: Connection::Solid, remove_unconnected_islands: false, ..Options::default() };
    session
        .apply(ADD_ZONE, &json!({"target":other_target,"layer":layer,"points":points,"options":options,"expected_revision":session.revision()}))
        .unwrap();
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();

    let run_cold_fill = |workers: usize| {
        let project = decode_packed(&packed).unwrap().project;
        let board = project.board_view(target).unwrap();
        assert!(board.filled_zones().is_none(), "decoded project must start with a cold fill cache");
        super::FILL_WORKER_REQUEST.with(|last| last.set(None));
        super::FILL_BATCH_TRACE.with(|last| last.set(None));
        let fill = board.fill_for_check_with_workers(workers).unwrap();
        assert_eq!(super::FILL_WORKER_REQUEST.with(std::cell::Cell::get), Some(workers));
        let trace = super::FILL_BATCH_TRACE.with(std::cell::Cell::get).expect("fill batch trace recorded");
        (fill, trace)
    };

    let (single, single_trace) = run_cold_fill(1);
    assert_eq!(single.zones.len(), 2);
    assert_eq!(single_trace.max_zone_group, 1, "workers=1 must not group peer zones for parallel dispatch");
    assert_eq!(single_trace.off_thread_zones, 0, "workers=1 must run every zone on the calling thread");
    assert_eq!(single_trace.max_inner_workers, 1);
    let single_bytes = single.comparison_bytes().unwrap();

    for workers in [2, 4, 100] {
        let (multi, multi_trace) = run_cold_fill(workers);
        assert_eq!(multi.comparison_bytes().unwrap(), single_bytes, "peer-zone fill bytes diverged for workers={workers}");
        let expected_group = if super::batch::active_workers(workers, 2) > 1 { 2 } else { 1 };
        assert_eq!(multi_trace.max_zone_group, expected_group, "unexpected peer-zone batching for workers={workers}");
        if multi_trace.max_zone_group > 1 {
            assert_eq!(multi_trace.max_inner_workers, 1, "parallel peer zones must not multiply inner workers");
        } else {
            assert_eq!(multi_trace.off_thread_zones, 0, "singleton peer-zone fallback must run on the calling thread");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    super::batch::with_unavailable_pool(|| {
        for workers in [2, 4, 100] {
            assert_eq!(super::batch::active_workers(workers, 2), 1);
            let (fallback, fallback_trace) = run_cold_fill(workers);
            assert_eq!(fallback.comparison_bytes().unwrap(), single_bytes, "unavailable-pool fill bytes diverged for workers={workers}");
            assert_eq!(fallback_trace.max_zone_group, 1, "unavailable pool must fall back to singleton groups for workers={workers}");
            assert_eq!(fallback_trace.off_thread_zones, 0, "unavailable pool must not run zones off-thread for workers={workers}");
        }
    });

    let run_cold_drc = |workers: usize| {
        let project = decode_packed(&packed).unwrap().project;
        let board = project.board_view(target).unwrap();
        assert!(board.filled_zones().is_none());
        super::FILL_BATCH_TRACE.with(|last| last.set(None));
        let report = board.check_design_with_workers(board.effective_rules().values, workers);
        let trace = super::FILL_BATCH_TRACE.with(std::cell::Cell::get).expect("DRC cold fill batch trace recorded");
        (serde_json::to_value(report).unwrap(), trace)
    };
    let (drc_1, drc_1_trace) = run_cold_drc(1);
    assert_eq!(drc_1_trace.max_zone_group, 1);
    assert_eq!(drc_1_trace.off_thread_zones, 0);
    assert_eq!(drc_1_trace.max_inner_workers, 1);
    let (drc_4, _) = run_cold_drc(4);
    assert_eq!(drc_4, drc_1);
}

#[test]
fn peer_zones_reserve_both_outlines_and_publish_in_id_order() {
    let mut session = fixture(Connection::Solid, 0);
    let v = view(&session);
    let first = &v.zones()[0];
    let layer = first.layers[0];
    let net = first.net;
    let other = obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(net)).unwrap();
    let target = v.net_class_target_for_copper(&other.object.name).unwrap().unwrap();
    let points =
        [[8_000_000, 5_000_000], [16_000_000, 5_000_000], [16_000_000, 15_000_000], [8_000_000, 15_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { connection: Connection::Solid, remove_unconnected_islands: false, ..Options::default() };
    session
        .apply(ADD_ZONE, &json!({"target":target,"layer":layer,"points":points,"options":options,"expected_revision":session.revision()}))
        .unwrap();
    let v = view(&session);
    let mut progress = Vec::new();
    let result = compute_cancellable(v, None, &mut |n| progress.push(n)).unwrap();
    assert_eq!(progress, [1, 2]);
    assert_eq!(result.zones.len(), 2);
    assert!(result.zones[0].id < result.zones[1].id);
    // The inner zone lies entirely within its peer's authored outline.
    // Its own outline excludes copper even though no inner fill survives.
    assert!(result.zones.iter().find(|z| z.net != net).unwrap().islands.is_empty());
    let outer = result.zones.iter().find(|z| z.net == net).unwrap();
    assert!(!outer.islands.is_empty());
    let inner = zone_material(v.zones().iter().find(|z| z.net != net).unwrap()).unwrap();
    for island in &outer.islands {
        assert!(clip(&island.region, &inner, Operation::Intersection).unwrap().is_empty());
    }
}

#[test]
fn higher_priority_foreign_fill_reserves_the_larger_zone_clearance() {
    let mut s = fixture(Connection::Solid, 0);
    let (net, layer) = {
        let v = view(&s);
        (v.zones()[0].net, v.zones()[0].layers[0])
    };
    let geometry = BoardGeometry::new(view(&s));
    let other = obstacles(view(&s), &geometry).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(net)).unwrap();
    let target = view(&s).net_class_target_for_copper(&other.object.name).unwrap().unwrap();
    let points =
        [[8_000_000, 5_000_000], [16_000_000, 5_000_000], [16_000_000, 15_000_000], [8_000_000, 15_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE,&json!({"target":target,"layer":layer,"points":points,"options":Options{priority:1,connection:Connection::Solid,clearance_nm:Some(800_000),..Options::default()},"expected_revision":s.revision()})).unwrap();
    let result = compute(view(&s)).unwrap();
    assert_eq!(result.zones.len(), 2);
    for high in &result.zones[0].islands {
        for low in &result.zones[1].islands {
            assert!(clip(&low.region, &high.region.offset(800_000).unwrap(), Operation::Intersection).unwrap().is_empty());
        }
    }
}

/// Add authored intent through production commands to the accepted physical fixture.
pub(in crate::board) fn fixture(connection: Connection, min_area: u64) -> Session {
    let mut s = routed_fixture();
    super::super::drc::tests::outline(&mut s);
    let pad = {
        let v = view(&s);
        let line = v.ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layer = copper_layers(&s)[0];
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE,&json!({"layer":layer,"target":target,"points":points,"options":Options{connection,min_island_area_nm2:min_area,..Options::default()},"expected_revision":s.revision()})).unwrap();
    s
}

#[test]
fn solid_fill_obeys_foreign_clearance_and_joins_same_net_pads() {
    let s = fixture(Connection::Solid, 0);
    let v = view(&s);
    let before = v.ratsnest().unwrap().lines.len();
    let result = compute(v).unwrap();
    assert!(result.problems.is_empty(), "{:?}", result.problems);
    assert!(!result.zones[0].islands.is_empty());
    let geometry = BoardGeometry::new(v);
    let objects = obstacles(v, &geometry).unwrap();
    for island in &result.zones[0].islands {
        for other in objects.iter().filter(|o| o.net != Some(result.zones[0].net) && o.object.layers.contains(&result.zones[0].layer)) {
            assert!(
                clip(&island.region, &region(&other.object.contour, v.effective_rules().values.clearance_nm).unwrap(), Operation::Intersection)
                    .unwrap()
                    .is_empty(),
                "foreign clearance to {}",
                other.object.name
            );
        }
    }
    assert!(v.ratsnest_with_copper(&result.copper).unwrap().lines.len() < before);
}

/// A footprint can isolate its pads in a solid zone, and a pad can override that
/// connection mode while continuing to inherit the authored gap.
#[test]
fn pad_process_precedence_controls_solid_zone_contacts() {
    use super::super::{definition::USER_ARTWORK_FORMAT, pad_process};
    let source = fixture(Connection::Solid, 0);
    let board_view = view(&source);
    let net = board_view.zones()[0].net;
    let zone_layer = board_view.zones()[0].layers[0];
    let first = obstacles(board_view, &BoardGeometry::new(board_view))
        .unwrap()
        .into_iter()
        .find(|pad| pad.pad && pad.net == Some(net) && pad.object.layers.contains(&zone_layer))
        .unwrap();
    let (footprint, number) = first.object.name.split_once(':').unwrap();
    let footprint_id = footprint.strip_prefix("footprint-").unwrap().parse::<u64>().unwrap();
    let mut snapshot = source.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut snapshot.board);
    let key = board.footprints().iter().find(|placed| placed.id == footprint_id).unwrap().key().unwrap();
    for definition in board.definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = USER_ARTWORK_FORMAT.into();
        definition.process =
            Some(Process { zone_connection: Some(pad_process::Connection::None), thermal_gap_nm: Some(650_000), ..Process::default() });
    }
    let isolated = snapshot.boards().next().unwrap();
    let isolated_fill = compute(isolated).unwrap();
    assert!(!isolated_fill.zones[0].islands.is_empty());
    let isolated_pads = obstacles(isolated, &BoardGeometry::new(isolated)).unwrap();
    let same_net = |pad: &&Obstacle| pad.pad && pad.net == Some(net) && pad.object.layers.contains(&zone_layer);
    assert!(isolated_pads.iter().filter(same_net).all(|pad| {
        isolated_fill.zones[0].islands.iter().all(|island| !intersects_copper(&island.region, &pad.object.contour, 650_000).unwrap())
    }));

    let board = Arc::make_mut(&mut snapshot.board);
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.pads.iter_mut().find(|pad| pad.number == number).unwrap().process =
        Some(Process { zone_connection: Some(pad_process::Connection::Solid), ..Process::default() });
    let packed = crate::persistence::encode_packed(Arc::new(snapshot)).unwrap();
    let reopened = crate::persistence::decode_packed(&packed).unwrap().project;
    let board_view = reopened.boards().next().unwrap();
    let filled = compute(board_view).unwrap();
    let islands = &filled.zones[0].islands;
    assert!(!islands.is_empty());
    let mut solid = 0;
    for pad in obstacles(board_view, &BoardGeometry::new(board_view))
        .unwrap()
        .into_iter()
        .filter(|pad| pad.pad && pad.net == Some(net) && pad.object.layers.contains(&zone_layer))
    {
        let (mode, gap, _) = pad.process.resolve(&board_view.zones()[0].options, pad.through_hole);
        assert_eq!(gap, 650_000);
        if mode == Connection::Solid {
            assert!(islands.iter().any(|island| intersects_copper(&island.region, &pad.object.contour, 0).unwrap()));
            solid += 1;
        } else {
            assert_eq!(mode, Connection::None);
            assert!(islands.iter().all(|island| !intersects_copper(&island.region, &pad.object.contour, gap).unwrap()));
        }
    }
    assert!(solid > 0);
}

#[test]
fn thermal_spokes_connect_and_no_connect_style_does_not() {
    let thermal = fixture(Connection::Thermal, 0);
    let v = view(&thermal);
    let filled = compute(v).unwrap();
    assert!(v.ratsnest_with_copper(&filled.copper).unwrap().lines.len() < v.ratsnest().unwrap().lines.len());
    let isolated = fixture(Connection::None, 0);
    let v = view(&isolated);
    let filled = compute(v).unwrap();
    assert_eq!(v.ratsnest_with_copper(&filled.copper).unwrap().lines.len(), v.ratsnest().unwrap().lines.len());
}

/// A contact-preserving move checks only direct pad, track and via contacts. Pour connectivity
/// is derived from a fill, so a move that takes the zone off pads it joined is accepted as one
/// edit, and the next refill shows the pads unjoined again.
#[test]
fn contact_preserving_move_leaves_pour_connectivity_to_refill() {
    let mut s = fixture(Connection::Solid, 0);
    let unfilled = view(&s).ratsnest().unwrap().lines.len();
    let refilled = |s: &Session| {
        let v = view(s);
        v.ratsnest_with_copper(&compute(v).unwrap().copper).unwrap().lines.len()
    };
    assert!(refilled(&s) < unfilled, "the pour joins same-net pads");
    let (board, zone) = (view(&s).target.board, view(&s).zones()[0].id);
    let revision = s.revision();
    // The pads sit at y = 2 mm; 30 mm up leaves the zone over none of them.
    let moved = s.apply(
        crate::board::movement::MOVE_ITEMS,
        &json!({"board":board,"items":{"zones":[zone]},"dx_nm":0,"dy_nm":30_000_000,"preserve_contacts":true,"expected_revision":revision}),
    );
    assert!(moved.is_ok(), "{moved:?}");
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(refilled(&s), unfilled, "the refill no longer joins the pads");
}

#[test]
fn dropping_material_does_not_prove_connections_and_saved_intent_is_unchanged() {
    let s = fixture(Connection::Solid, 5_000_000_000_000_000);
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let v = view(&s);
    let filled = compute(v).unwrap();
    assert!(filled.zones[0].islands.is_empty());
    assert!(filled.zones[0].dropped > 0);
    assert!(!filled.problems.is_empty());
    assert_eq!(v.ratsnest_with_copper(&filled.copper).unwrap().lines.len(), v.ratsnest().unwrap().lines.len());
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn a_completed_source_slot_updates_connectivity_without_a_document_edit() {
    let s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let unfilled = view(&s).ratsnest().unwrap().lines.len();
    let mut job = s.prepare_zone_fill(target, false).unwrap();
    assert!(view(&s).filled_zones().is_none());
    assert!(job.step(1));
    assert!(job.take_result().unwrap().is_some());
    assert!(view(&s).filled_zones().unwrap().is_ok());
    assert!(view(&s).ratsnest().unwrap().lines.len() < unfilled);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn disposable_preview_reads_do_not_evict_the_live_source_slot() {
    let s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let mut job = s.prepare_zone_fill(target, false).unwrap();
    let mut preview = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut preview.board).zones[0].options.priority += 1;
    assert!(preview.board_view(target).unwrap().filled_zones().is_none());
    assert!(job.step(1));
    let completed = job.take_result().unwrap().unwrap();
    assert!(Arc::ptr_eq(&view(&s).filled_zones().unwrap().unwrap(), &completed));
    assert!(preview.board_view(target).unwrap().filled_zones().is_none());
    assert!(Arc::ptr_eq(&view(&s).filled_zones().unwrap().unwrap(), &completed));
}

#[test]
fn cancellation_and_replaced_sources_never_publish_partial_or_current_copper() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let mut canceled = s.prepare_zone_fill(target, false).unwrap();
    canceled.cancellation().store(true, Ordering::Release);
    assert!(canceled.step(1));
    assert!(canceled.take_result().unwrap().is_none());
    assert!(view(&s).filled_zones().is_none());
    let mut old = s.prepare_zone_fill(target, false).unwrap();
    let zone = view(&s).zones()[0].id;
    s.apply(
        super::super::zones::SET_ZONE,
        &json!({"zone":zone,"options":Options{connection:Connection::None,..Options::default()},"expected_revision":s.revision()}),
    )
    .unwrap();
    let new = s.prepare_zone_fill(target, false).unwrap();
    assert!(!old.source().is_current(&s));
    assert!(new.source().is_current(&s));
    assert!(old.step(1));
    // A captured slot displaced by another source no longer yields even an obsolete fill.
    assert!(old.take_result().unwrap().is_none());
    assert!(view(&s).filled_zones().is_none());
}

/// A cold browser check prepares all analytic zone work in isolation, then resumes the
/// ordinary incremental checker with identical findings and request provenance.
#[test]
fn isolated_zone_diagnostics_agree_with_the_complete_checker() {
    let s = fixture(Connection::Thermal, 0);
    let params = json!({"clearance_nm":500_000});
    let mut job = s.design_check_job(&params).unwrap();
    let request = job.browser_zone_request().unwrap().unwrap();
    let response = super::worker::execute(&request);
    job.accept_browser_zones(&response).unwrap();
    assert!(view(&s).filled_zones().unwrap().is_ok());
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), s.check_design(&params).unwrap());
}

/// Authored changes, Undo/Redo and native reopening all select geometry from their own
/// immutable source; a saved document never revives a cached fill from another state.
#[test]
fn edits_undo_redo_and_reopen_invalidate_derived_material() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let ready = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");
    let connected = view(&s).ratsnest().unwrap().lines.len();
    let zone = view(&s).zones()[0].id;
    s.apply(
        super::super::zones::SET_ZONE,
        &json!({"zone":zone,"options":Options{connection:Connection::None,..Options::default()},"expected_revision":s.revision()}),
    )
    .unwrap();
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let disconnected = view(&s).ratsnest().unwrap().lines.len();
    assert!(disconnected > connected);
    s.apply("edit.undo", &json!(null)).unwrap();
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), connected);
    s.apply("edit.redo", &json!(null)).unwrap();
    assert!(view(&s).filled_zones().is_none());
    let docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), disconnected);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}

/// Renaming the project changes no board geometry, so a completed pour stays ready and
/// fabrication export does not need another Pour copper.
#[test]
fn renaming_the_project_keeps_the_completed_fill() {
    let mut s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let (generation, fill) = view(&s).completed_zone_fill().unwrap();
    s.apply("project.rename", &json!({"name":"Renamed board"})).unwrap();
    let (renamed_generation, renamed_fill) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(renamed_generation, generation);
    assert!(Arc::ptr_eq(&renamed_fill, &fill));
    let status = s.execute(super::INSPECT_FILL, &json!({"board":target.board})).unwrap();
    assert_eq!(status["zone_fill"]["result"]["state"], "ready");
}

/// Cancellation, altered worker zone ownership and malformed display indices cannot publish
/// apparently ready material even if the response repeats the right native-source fingerprint.
#[test]
fn worker_response_validation_and_cancellation_preserve_unavailable_state() {
    let s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let mut job = s.prepare_zone_fill(target, true).unwrap();
    let request = job.worker_request().unwrap();
    let response = super::worker::execute(&request);
    let wire: serde_json::Value = serde_json::from_str(&response).unwrap();
    for field in ["identity", "mesh"] {
        let mut bad = wire.clone();
        if field == "identity" {
            bad["result"]["Ok"]["zones"][0]["net"] = json!(Uuid::from_u128(u128::MAX));
        } else {
            bad["result"]["Ok"]["zones"][0]["islands"][0]["mesh"]["triangles"][0] = json!([u32::MAX, u32::MAX, u32::MAX]);
        }
        let mut candidate = s.prepare_zone_fill(target, true).unwrap();
        candidate.worker_request().unwrap();
        assert!(candidate.accept_worker_response(&bad.to_string()).is_err());
        assert!(!view(&s).filled_zones().is_some_and(|r| r.is_ok()));
    }
    let mut canceled = s.prepare_zone_fill(target, true).unwrap();
    canceled.worker_request().unwrap();
    canceled.cancellation().store(true, Ordering::Release);
    assert!(canceled.accept_worker_response(&response).is_err());
    assert!(view(&s).filled_zones().is_none());
}

/// A foreign route across a plane splits actual physical material; moving that same route
/// clears the barrier and drops the newly satisfied airwire after refill. Native reopening
/// regenerates identical analytic islands without saving any derived copper.
#[test]
fn moving_a_track_and_refilling_updates_material_and_airwires_deterministically() {
    let mut s = fixture(Connection::Solid, 0);
    let layer = copper_layers(&s)[0];
    s.apply(crate::ADD_TRACKS,&json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":12_000_000,"y_nm":-10_000_000},{"x_nm":12_000_000,"y_nm":40_000_000}],"expected_revision":s.revision()})).unwrap();
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let split = view(&s).ratsnest().unwrap().lines.len();
    assert!(view(&s).filled_zones().unwrap().unwrap().zones[0].islands.len() >= 2);
    let track = view(&s).tracks()[0].id;
    s.apply(crate::MOVE_TRACKS, &json!({"tracks":[track],"dx_nm":30_000_000,"dy_nm":0,"expected_revision":s.revision()})).unwrap();
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert!(view(&s).ratsnest().unwrap().lines.len() < split);
    let original = view(&s).filled_zones().unwrap().unwrap();
    let profiles = original.zones[0].islands.iter().map(|island| island.region.worker_bytes().unwrap()).collect::<Vec<_>>();
    let docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let reopened = view(&s).filled_zones().unwrap().unwrap();
    assert_eq!(profiles, reopened.zones[0].islands.iter().map(|island| island.region.worker_bytes().unwrap()).collect::<Vec<_>>());
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}

/// Terminal host failure is visible to every reader, while an obsolete source cannot mark
/// the replacement board unavailable or overwrite a successfully published result.
#[test]
fn host_failure_is_explicit_and_stale_failures_cannot_poison_new_work() {
    let mut s = fixture(Connection::Solid, 0);
    let old = s.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(s.fail_zone_fill(old.source(), "Worker could not load".into()));
    assert!(view(&s).filled_zones().unwrap().unwrap_err().contains("could not load"));
    let zone = view(&s).zones()[0].id;
    s.apply(
        super::super::zones::SET_ZONE,
        &json!({"zone":zone,"options":Options{connection:Connection::None,..Options::default()},"expected_revision":s.revision()}),
    )
    .unwrap();
    let current = s.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(!s.fail_zone_fill(old.source(), "late failure".into()));
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert!(!s.fail_zone_fill(current.source(), "late duplicate".into()));
    assert!(view(&s).filled_zones().unwrap().is_ok());
}

/// A new schematic merge does not rewrite the board's accepted net history. If current zone
/// intent bridges those formerly distinct nets, the physical short report must see that fill
/// and retained connectivity must classify the bridging island as Unknown on native and worker
/// fills while a normal same-net bridge stays Connected.
#[test]
fn fill_bridges_are_visible_to_accepted_net_short_diagnostics() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let geometry = BoardGeometry::new(view(&s));
    let objects = obstacles(view(&s), &geometry).unwrap();
    let net = view(&s).zones()[0].net;
    let a = objects.iter().find(|o| o.pad && o.net == Some(net)).unwrap();
    let b = objects.iter().find(|o| o.pad && o.net.is_some() && o.net != Some(net)).unwrap();
    let pad_key = |object: &Obstacle| {
        let (footprint, pad) = object.object.name.split_once(':').unwrap();
        (footprint.to_owned(), pad.to_owned())
    };
    let status = |fill: &Fill, root| fill.connectivity().flatten().find(|info| info.component == IslandComponent::Copper(root)).unwrap().status;
    let (pad_a, pad_b) = (pad_key(a), pad_key(b));
    let control = compute(view(&s)).unwrap();
    let control_root = control.copper.pads[&pad_a];
    assert!(control.copper.pads.values().filter(|&&root| root == control_root).count() >= 2);
    assert_ne!(control.copper.pads[&pad_b], control_root);
    assert_eq!(status(&control, control_root), IslandStatus::Connected);
    let terminals = |object: &Obstacle| {
        let (footprint, pad) = object.object.name.split_once(':').unwrap();
        let pad = super::super::Pad::parse(footprint, pad).unwrap();
        let (component, pin) = view(&s).project().board.component_pin_for(pad).unwrap();
        json!({"symbol":view(&s).project().all_symbols().find(|symbol|symbol.component_id()==format!("component-{component}")).unwrap().id(),"terminal":pin})
    };
    let (from, to) = (terminals(a), terminals(b));
    let address = a.object.name.clone();
    s.apply(crate::CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":s.revision()})).unwrap();
    let target = view(&s).net_class_target_for_copper(&address).unwrap().unwrap();
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"target":target,"expected_revision":s.revision()})).unwrap();
    let report = s.check_design(&json!({})).unwrap();
    assert!(report["counts"]["short"].as_u64().unwrap_or(0) > 0, "{report:#}");
    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(7) {}
    assert_eq!(json!(job.take_report().unwrap()), report);
    let native = compute(view(&s)).unwrap();
    let bridged_root = native.copper.pads[&pad_a];
    assert_eq!(native.copper.pads[&pad_b], bridged_root);
    assert_eq!(status(&native, bridged_root), IslandStatus::Unknown);
    let mut fill_job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let response = worker::execute(&fill_job.worker_request().unwrap());
    let browser = fill_job.accept_worker_response(&response).unwrap().unwrap();
    assert!(browser.connectivity().eq(native.connectivity()));
    let browser_root = browser.copper.pads[&pad_a];
    assert_eq!(browser.copper.pads[&pad_b], browser_root);
    assert_eq!(status(&browser, browser_root), IslandStatus::Unknown);
}

/// Explicit removal persists across authored edits/checks while revoking previously captured
/// work; an explicit pour restores physical connections without changing saved intent/history.
#[test]
fn remove_pours_revokes_jobs_and_stays_unfilled_until_explicit_pour() {
    let mut s = fixture(Connection::Solid, 0);
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let connected = view(&s).ratsnest().unwrap().lines.len();
    let bytes = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let target = view(&s).target;
    let mut old = s.prepare_zone_fill(target, true).unwrap();
    let response = super::worker::execute(&old.worker_request().unwrap());
    let check = s.design_check_job(&json!({})).unwrap();
    let route = s.copper_preparation(target).unwrap();
    let result = s.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(result["zone_fill"]["result"]["state"], "unfilled");
    assert!(!old.source().is_current(&s));
    assert!(!check.source().is_current(&s));
    assert!(!route.source().is_current(&s));
    assert!(old.accept_worker_response(&response).is_err());
    old.step(1);
    assert!(old.take_result().unwrap().is_none());
    assert!(view(&s).filled_zones().is_none());
    assert!(view(&s).ratsnest().unwrap().lines.len() > connected);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    let mut check = s.design_check_job(&json!({})).unwrap();
    assert!(check.browser_zone_request().is_none());
    while !check.step(7) {}
    let report = check.take_report().unwrap();
    assert!(report.counts.get(&super::super::drc::Kind::ZoneFillUnavailable).copied().unwrap_or(0) > 0);
    assert!(!view(&s).zone_fill_enabled());
    let zone = view(&s).zones()[0].id;
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"options":Options{priority:1,..Options::default()},"expected_revision":s.revision()}))
        .unwrap();
    assert!(s.prepare_zone_fill(target, false).is_err());
    assert!(s.execute(REFILL_ZONES, &json!({"board":Uuid::nil()})).is_err());
    assert!(!view(&s).zone_fill_enabled());
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), connected);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// The explicit Pour copper command clips oversize zone intent to the board's authored edge
/// limit. A numeric boundary sample checks the 2 nm reserve beside the allowed inset.
#[test]
fn explicit_pour_respects_board_edge_clearance_after_removal() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let points = [[-8_000_000, -8_000_000], [28_000_000, -8_000_000], [28_000_000, 38_000_000], [-8_000_000, 38_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"points":points,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::SET_RULES,&json!({"board":view(&s).target.board,"rules":super::super::rules::Values{edge_clearance_nm:600_000,..super::super::rules::Values::default()},"expected_revision":s.revision()})).unwrap();
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let filled = view(&s).filled_zones().unwrap().unwrap();
    let (board, chord_error_nm) = board_with_error(view(&s)).unwrap();
    assert_eq!(chord_error_nm, 0);
    let inset = board.offset(-600_000).unwrap();
    assert!(!filled.zones[0].islands.is_empty());
    for island in &filled.zones[0].islands {
        assert!(clip(&island.region, &inset, Operation::Difference).unwrap().is_empty());
    }
    let material = &filled.zones[0].islands[0].region;
    assert_eq!(material.contains([-4_400_001, 0]).unwrap(), Some(false));
    assert_eq!(material.contains([-4_399_997, 0]).unwrap(), Some(true));
}

/// Current part-group records and adopted assembly profiles survive pouring/removal and the
/// same native-document worker transport without becoming another connectivity graph.
#[test]
fn current_project_metadata_survives_pour_remove_and_worker_transport() {
    let mut s = fixture(Connection::Solid, 0);
    s.apply(crate::part_groups::CREATE, &json!({"name":"Power section","expected_revision":s.revision()})).unwrap();
    let group = s.project().unwrap().part_groups().groups[0].id;
    let part = s.project().unwrap().symbols()[0].component_id();
    s.apply(crate::part_groups::SET_GROUPS, &json!({"part_instance":part,"groups":[group],"expected_revision":s.revision()})).unwrap();
    let profile = crate::fresh_id().unwrap();
    s.apply(
        crate::SET_ASSEMBLY_PROFILE,
        &json!({"profile":profile,"content":{"revision":1,"name":"Assembly","provenance":{"kind":"authored"}},"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut adoption = json!({"board":view(&s).target.board,"profile":profile,"revision":1,"expected_revision":s.revision()});
    let preview = s.execute(crate::PREVIEW_ASSEMBLY_PROFILE, &adoption).unwrap();
    adoption["acceptance"] = preview["acceptance"].clone();
    s.apply(crate::ADOPT_ASSEMBLY_PROFILE, &adoption).unwrap();
    let native = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let response = super::worker::execute(&job.worker_request().unwrap());
    assert!(job.accept_worker_response(&response).unwrap().is_some());
    assert_eq!(s.project().unwrap().part_groups().groups[0].id, group);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), native);
    assert_eq!(s.revision(), revision);
    let reopened = crate::persistence::decode_documents(&native).unwrap();
    assert_eq!(reopened.part_groups(), s.project().unwrap().part_groups());
    assert_eq!(reopened.assembly_profiles, s.project().unwrap().assembly_profiles);
    assert_eq!(reopened.board.assembly_profiles, s.project().unwrap().board.assembly_profiles);
    assert_eq!(crate::persistence::encode_documents(reopened).unwrap(), native);
}

/// Recovery observers record authored edits, while shared pour/remove commands only change
/// derived authority. Both command entry points leave the journal baseline and revision intact.
#[test]
fn derived_pour_commands_do_not_report_recoverable_edits() {
    #[derive(Debug, Default)]
    struct Log(std::sync::Mutex<Vec<String>>);
    impl crate::edits::EditObserver for Log {
        /// A snapshot notification is separate from the command log checked here.
        fn opened(&self, _project: Arc<crate::Project>) {}

        /// Retain command identities so an unexpected derived edit cannot hide behind a count.
        fn committed(&self, edit: crate::edits::CommittedEdit) {
            self.0.lock().unwrap().push(edit.command);
        }
    }
    let mut s = fixture(Connection::Solid, 0);
    let log = Arc::new(Log::default());
    s.observe_edits(Some(log.clone()));
    let native = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    for command in [REFILL_ZONES, UNFILL_ZONES] {
        s.apply(command, &json!({})).unwrap();
        s.execute(command, &json!({})).unwrap();
    }
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), native);
    assert!(log.0.lock().unwrap().is_empty());
    s.apply("project.rename", &json!({"name":"Recovery still observes edits"})).unwrap();
    assert_eq!(*log.0.lock().unwrap(), ["project.rename"]);
}

/// A valid-source kernel refusal is an unavailable-zone finding, while malformed, foreign,
/// missing-diagnostics and invalid-geometry responses cannot resume a browser check.
#[test]
fn browser_fill_failure_continues_other_checks_but_invalid_responses_fail() {
    let mut s = fixture(Connection::Solid, 0);
    let ids: Vec<_> = view(&s).drawings().iter().map(|d| d.id).collect();
    for id in ids {
        s.apply(crate::DELETE_DRAWING, &json!({"drawing":id,"expected_revision":s.revision()})).unwrap();
    }
    let params = json!({});
    let mut job = s.design_check_job(&params).unwrap();
    let request = job.browser_zone_request().unwrap().unwrap();
    let response = super::worker::execute(&request);
    let wire: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert!(wire["result"]["Err"].as_str().unwrap().contains("closed Board Outline"));
    for invalid in ["not JSON".to_owned(), {
        let mut other = wire.clone();
        other["source"] = json!("foreign");
        other.to_string()
    }] {
        assert!(job.accept_browser_zones(&invalid).is_err());
    }
    job.accept_browser_zones(&response).unwrap();
    while !job.step(7) {}
    let report = job.take_report().unwrap();
    assert!(report.counts.get(&super::super::drc::Kind::ZoneFillUnavailable).copied().unwrap_or(0) > 0);
    assert!(report.counts.get(&super::super::drc::Kind::Unconnected).copied().unwrap_or(0) > 0);
    assert_eq!(json!(report), s.check_design(&params).unwrap());

    let s = fixture(Connection::Solid, 0);
    let mut job = s.design_check_job(&params).unwrap();
    let request = job.browser_zone_request().unwrap().unwrap();
    let response = super::worker::execute(&request);
    let wire: serde_json::Value = serde_json::from_str(&response).unwrap();
    let mut missing = wire.clone();
    missing["diagnostics"] = serde_json::Value::Null;
    assert!(job.accept_browser_zones(&missing.to_string()).unwrap_err().contains("omitted checker diagnostics"));
    assert!(view(&s).filled_zones().is_none(), "malformed success must not publish material");
    let mut broken = wire.clone();
    broken["result"]["Ok"]["members"] = json!([[999999999]]);
    assert!(job.accept_browser_zones(&broken.to_string()).is_err());
    s.prepare_zone_fill(view(&s).target, true).unwrap();
    assert!(job.accept_browser_zones(&response).is_err());
}

/// Incremental phases use the material accepted with zone diagnostics even after the shared
/// slot is replaced. Hosts still reject jobs whose live authority has been revoked.
#[test]
fn incremental_checks_retain_the_fill_used_for_zone_diagnostics() {
    for browser in [false, true] {
        let s = fixture(Connection::Solid, 0);
        let params = json!({});
        let mut job = s.design_check_job(&params).unwrap();
        if browser {
            let request = job.browser_zone_request().unwrap().unwrap();
            job.accept_browser_zones(&super::worker::execute(&request)).unwrap();
        }
        while job.progress().stage != "Copper clearance" {
            assert!(!job.step(32));
        }
        let expected = s.check_design(&params).unwrap();
        s.prepare_zone_fill(view(&s).target, true).unwrap();
        assert!(view(&s).filled_zones().is_none());
        while !job.step(32) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "browser={browser}");
    }
}

/// Browser DRC cannot consume a winning-looking reply when the same slot already recorded
/// an unavailable fill; equal independently computed material may reuse the canonical winner.
#[test]
fn browser_checker_uses_only_canonical_same_slot_material() {
    for (failure, native_winner) in [(true, false), (false, false), (false, true)] {
        let s = fixture(Connection::Solid, 0);
        let target = view(&s).target;
        let mut fill_job = s.prepare_zone_fill(target, false).unwrap();
        let params = json!({"board":target.board});
        let mut checker = s.design_check_job(&params).unwrap();
        let request = checker.browser_zone_request().unwrap().unwrap();
        let response = super::worker::execute(&request);
        assert!(serde_json::from_str::<serde_json::Value>(&response).unwrap()["result"]["Ok"].is_object());
        let expected = if failure {
            assert!(s.fail_zone_fill(fill_job.source(), "Automatic fill worker failed".into()));
            assert!(view(&s).filled_zones().unwrap().is_err());
            None
        } else if native_winner {
            assert!(fill_job.step(1));
            let fill = fill_job.take_result().unwrap().unwrap();
            assert!((0..fill.zones[0].islands.len()).any(|index| matches!(fill.island_component(0, index), Some(IslandComponent::Copper(_)))));
            Some(fill)
        } else {
            let request = fill_job.worker_request().unwrap();
            Some(fill_job.accept_worker_response(&super::worker::execute(&request)).unwrap().unwrap())
        };
        if expected.is_some() {
            let mut wrong: serde_json::Value = serde_json::from_str(&response).unwrap();
            let clearance = &mut wrong["result"]["Ok"]["zones"][0]["clearance_nm"];
            *clearance = json!(clearance.as_i64().unwrap() + 1);
            assert!(checker.accept_browser_zones(&wrong.to_string()).unwrap_err().contains("published material"));
        }
        checker.accept_browser_zones(&response).unwrap();
        assert!(checker.source().is_current(&s));
        while !checker.step(32) {}
        let report = checker.take_report().unwrap();
        let unavailable = super::super::drc::Kind::ZoneFillUnavailable;
        if let Some(expected) = expected {
            assert!(!report.counts.contains_key(&unavailable));
            assert!(Arc::ptr_eq(&view(&s).filled_zones().unwrap().unwrap(), &expected));
        } else {
            assert!(report.counts.contains_key(&unavailable));
            assert_eq!(view(&s).filled_zones().unwrap().unwrap_err(), "Automatic fill worker failed");
        }
        assert_eq!(json!(report), s.check_design(&params).unwrap());
    }
}

/// An older native DRC paused before its zone phase must not claim the cache from a
/// newer authored board that has already filled. Reject publication even if drained.
#[test]
fn late_native_check_keeps_newer_authored_fill_current() {
    let mut session = fixture(Connection::Solid, 0);
    let board = view(&session).target;
    let params = json!({"board":board.board});
    let mut late = session.design_check_job(&params).unwrap();
    while late.progress().stage != "Dimensions and shorts" {
        assert!(!late.step(7));
    }
    assert!(late.source().is_current(&session));
    assert!(view(&session).filled_zones().is_none());
    let zone = view(&session).zones()[0].id;
    session.apply(
        super::super::zones::SET_ZONE,
        &json!({"board":board.board,"zone":zone,"options":Options{connection:Connection::None,..Options::default()},"expected_revision":session.revision()}),
    ).unwrap();
    assert_eq!(session.execute(REFILL_ZONES, &params).unwrap()["zone_fill"]["result"]["state"], "ready");
    let (generation, fill) = view(&session).completed_zone_fill().unwrap();
    let bytes = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    assert!(!late.source().is_current(&session));
    while !late.step(7) {}
    assert!(!late.source().is_current(&session));
    let (still_current, current) = view(&session).completed_zone_fill().expect("obsolete native DRC displaced the newer fill");
    assert_eq!(still_current, generation);
    assert!(Arc::ptr_eq(&current, &fill));
    let mut fresh = session.design_check_job(&params).unwrap();
    while !fresh.step(7) {}
    assert!(fresh.source().is_current(&session));
    assert_eq!(json!(fresh.take_report().unwrap()), session.check_design(&params).unwrap());
    assert_eq!(session.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// A stricter diagnostic threshold checks retained foreign-zone material without regenerating it.
#[test]
fn stricter_diagnostics_detect_foreign_zone_island_clearance() {
    let mut s = fixture(Connection::Solid, 0);
    let (net, layer) = (view(&s).zones()[0].net, view(&s).zones()[0].layers[0]);
    let geometry = BoardGeometry::new(view(&s));
    let other = obstacles(view(&s), &geometry).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(net)).unwrap();
    let target = view(&s).net_class_target_for_copper(&other.object.name).unwrap().unwrap();
    let points =
        [[8_000_000, 5_000_000], [16_000_000, 5_000_000], [16_000_000, 15_000_000], [8_000_000, 15_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE,&json!({"target":target,"layer":layer,"points":points,"options":Options{priority:1,connection:Connection::Solid,..Options::default()},"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let fill = v.fill_for_check().unwrap();
    let native = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let minimum = diagnostics(v, &BoardGeometry::new(v), v.effective_rules().values);
    assert!(!minimum.iter().any(|p| p.message.contains("another zone's clearance")));
    let stricter = diagnostics(v, &BoardGeometry::new(v), super::super::rules::Values { clearance_nm: 500_000, ..v.effective_rules().values });
    let pair = stricter
        .iter()
        .find(|p| p.message.contains("another zone's clearance"))
        .unwrap_or_else(|| panic!("foreign material gap must be checked: {stricter:?}"));
    assert!(matches!(pair.kind, ProblemKind::Clearance));
    assert!(v.zones().iter().any(|z| z.id == pair.zone));
    assert!(v.zones().iter().any(|z| pair.items.contains(&z.id.to_string())));
    assert!(Arc::ptr_eq(&fill, &v.filled_zones().unwrap().unwrap()));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), native);
}

/// Main's synthetic via membership stays electrically and physically valid through pours,
/// native material-report format 25 and isolated fill transport.
#[test]
fn assigned_via_only_net_joins_its_zone_and_survives_report_worker_transport() {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].clone();
    s.apply(super::super::zones::DELETE_ZONES, &json!({"zones":[zone.id],"expected_revision":s.revision()})).unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":"Via only fill","style":"global","x_nm":-90_000_000,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let target =
        json!({"kind":"derived","anchor":registry["nets"].as_array().unwrap().iter().find(|n|n["name"]=="Via only fill").unwrap()["anchor"]});
    s.apply(crate::ADD_VIA, &json!({"at":{"x_nm":12_000_000,"y_nm":20_000_000},"target":target,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_ZONE,&json!({"layer":zone.layers[0],"target":target,"points":zone.points,"options":Options{connection:Connection::Solid,..Options::default()},"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias().last().unwrap().clone();
    let mut setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    let mut material = serde_json::to_value(super::super::materials::Material::new("Worker reports".into()).unwrap()).unwrap();
    material["cti"] = json!([{"cti_v":175,"material_group":"IIIa","basis":"minimum","source":{"document":"Synthetic report"}}]);
    setup.as_object_mut().unwrap().entry("materials").or_insert_with(|| json!([])).as_array_mut().unwrap().push(material);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let bytes = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(bytes.values().any(|b| String::from_utf8_lossy(b).contains(crate::persistence::CURRENT_BOARD_FORMAT)));
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let request = job.worker_request().unwrap();
    let fill = job.accept_worker_response(&super::worker::execute(&request)).unwrap().unwrap();
    let v = view(&s);
    let geometry = BoardGeometry::new(v);
    assert_eq!(
        obstacles(v, &geometry).unwrap().iter().find(|o| o.object.name == via.id.to_string()).unwrap().net,
        Some(via.net_assignment.unwrap().net)
    );
    let index = geometry.lands.len() + v.tracks().len() + v.vias().iter().position(|v| v.id == via.id).unwrap();
    assert!(fill.zones.iter().any(|z| z.islands.iter().any(|i| i.contacts.contains(&index))));
    let info = fill.island_connectivity(0, 0).unwrap();
    assert_eq!(info.status, IslandStatus::Unanchored);
    assert!(info.direct_via && !info.direct_pad);
    assert_eq!(v.copper_nets().unwrap().get(&via.id).map(String::as_str), Some("Via only fill"));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Each of the three pads of one accepted net gets a front track up to a via explicitly
/// assigned to that net. One back-copper zone of the net, with the given cutouts
/// and minimum island area, is the only copper that can join the vias. Returns the session
/// and the via IDs from left to right.
fn assigned_vias_under_a_zone(holes: &[[[i64; 2]; 4]], min_island_area_nm2: u64) -> (Session, Vec<Uuid>) {
    let mut s = routed_fixture();
    super::super::drc::tests::outline(&mut s);
    let [front, back] = copper_layers(&s).try_into().unwrap();
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let net = view(&s)
        .footprints()
        .find(|f| f.id == line.from.footprint)
        .unwrap()
        .pads
        .into_iter()
        .find(|p| p.number == line.from.pad.number.as_str())
        .unwrap()
        .net;
    let mut pads: Vec<_> = view(&s).footprints().flat_map(|f| f.pads).filter(|p| p.net == net).map(|p| p.center).collect();
    pads.sort_by_key(|p| p.x_nm);
    assert_eq!(pads.len(), 3);
    let target = view(&s).net_class_target_for_copper(&format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())).unwrap().unwrap();
    for pad in pads {
        let at = Point { x_nm: pad.x_nm, y_nm: 6_000_000 };
        super::super::track::tests::route(&mut s, front, &[pad, at]).unwrap();
        s.apply(crate::ADD_VIA, &json!({"at":at,"target":target,"expected_revision":s.revision()})).unwrap();
    }
    let p = |[x_nm, y_nm]: [i64; 2]| Point { x_nm, y_nm };
    let points = [[-10_000_000, -10_000_000], [30_000_000, -10_000_000], [30_000_000, 40_000_000], [-10_000_000, 40_000_000]].map(p);
    let holes: Vec<_> = holes.iter().map(|hole| hole.map(p)).collect();
    let options = Options { connection: Connection::Solid, min_island_area_nm2, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":back,"target":target,"points":points,"holes":holes,"options":options,"expected_revision":s.revision()}))
        .unwrap();
    let mut vias: Vec<_> = view(&s).vias().to_vec();
    vias.sort_by_key(|via| via.at.x_nm);
    (s, vias.into_iter().map(|via| via.id).collect())
}

/// The fill index of a via, as used by island contacts.
fn via_node(v: BoardView<'_>, via: Uuid) -> usize {
    super::super::track::lands(v).len() + v.tracks().len() + v.vias().iter().position(|other| other.id == via).unwrap()
}

/// The via keeps its explicit net in the document, in fill membership and in copper nets. The
/// expected copper-net name is the registry's display name for the zone's net.
fn assert_via_keeps_its_net(s: &Session, via: Uuid, zone_net: Uuid) {
    let v = view(s);
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    let name = rows["nets"].as_array().unwrap().iter().find(|row| row["id"] == json!(zone_net)).unwrap()["name"].as_str().unwrap().to_owned();
    let assigned = v.vias().iter().find(|other| other.id == via).unwrap().net_assignment.unwrap().net;
    assert_eq!(assigned, zone_net);
    let membership = obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.object.name == via.to_string()).unwrap().net;
    assert_eq!(membership, Some(zone_net));
    assert_eq!(v.copper_nets().unwrap().get(&via), Some(&name));
}

/// An explicitly assigned same-net via in a zone cutout keeps its net but gets no copper from
/// the pour, so the airwire to its pad stays. Without the cutout the same pour joins all three.
#[test]
fn a_zone_cutout_isolates_an_assigned_same_net_via_and_keeps_its_airwire() {
    let (joined, _) = assigned_vias_under_a_zone(&[], 0);
    let v = view(&joined);
    assert_eq!(v.ratsnest().unwrap().lines.len(), 3);
    let fill = compute(v).unwrap();
    assert_eq!(v.ratsnest_with_copper(&fill.copper).unwrap().lines.len(), 1, "the pour joins the three accepted pads");

    // A 4 mm square cutout around the rightmost via, which sits above its pad at x = 16.525 mm.
    let x = 16_525_000;
    let (s, vias) = assigned_vias_under_a_zone(
        &[[[x - 2_000_000, 4_000_000], [x + 2_000_000, 4_000_000], [x + 2_000_000, 8_000_000], [x - 2_000_000, 8_000_000]]],
        0,
    );
    let v = view(&s);
    let zone_net = v.zones()[0].net;
    let fill = compute(v).unwrap();
    assert!(fill.problems.is_empty(), "{:?}", fill.problems);
    let isolated = vias[2];
    assert!(fill.zones[0].islands.iter().all(|island| !island.contacts.contains(&via_node(v, isolated))));
    assert!(fill.zones[0].islands.iter().any(|island| island.contacts.contains(&via_node(v, vias[0]))));
    assert_eq!(fill.copper.vias[&vias[0]], fill.copper.vias[&vias[1]]);
    assert_ne!(fill.copper.vias[&isolated], fill.copper.vias[&vias[0]]);
    assert_eq!(v.ratsnest_with_copper(&fill.copper).unwrap().lines.len(), 2, "the isolated via's airwire stays");
    assert_via_keeps_its_net(&s, isolated, zone_net);
}

/// A cutout strip splits the zone into a lower island under all three vias and an upper island.
/// Minimum-area removal of the lower island gives the vias no connection through the retained
/// upper island, and every airwire stays. With the lower island kept, it joins the vias.
#[test]
fn removing_the_island_under_assigned_same_net_vias_keeps_their_airwires() {
    let strip = [[[-8_000_000, 9_000_000], [28_000_000, 9_000_000], [28_000_000, 10_000_000], [-8_000_000, 10_000_000]]];
    let (kept, _) = assigned_vias_under_a_zone(&strip, 0);
    let v = view(&kept);
    let fill = compute(v).unwrap();
    assert_eq!(fill.zones[0].islands.len(), 2);
    assert_eq!(v.ratsnest_with_copper(&fill.copper).unwrap().lines.len(), 1, "the lower island joins the three accepted pads");

    // The lower island is about 29.4 mm x 13.4 mm and the upper about 29.4 mm x 24.4 mm.
    let (s, vias) = assigned_vias_under_a_zone(&strip, 500_000_000_000_000);
    let v = view(&s);
    let zone_net = v.zones()[0].net;
    let fill = compute(v).unwrap();
    let zone = &fill.zones[0];
    assert_eq!(zone.islands.len(), 1, "the upper island is retained");
    assert!(zone.islands[0].region.bounds_nm().unwrap()[1] >= 10_000_000.0, "{:?}", zone.islands[0].region.bounds_nm());
    let [removed] = zone.removed.as_slice() else { panic!("{:?}", zone.removed) };
    assert_eq!(removed.reason, RemovalReason::MinimumArea);
    assert!(removed.bounds_nm[3] <= 9_000_000.0, "{removed:?}");
    for &via in &vias {
        assert!(zone.islands[0].contacts.iter().all(|&node| node != via_node(v, via)));
        assert_via_keeps_its_net(&s, via, zone_net);
    }
    assert_ne!(fill.copper.vias[&vias[0]], fill.copper.vias[&vias[1]]);
    assert_ne!(fill.copper.vias[&vias[1]], fill.copper.vias[&vias[2]]);
    assert_eq!(v.ratsnest_with_copper(&fill.copper).unwrap().lines.len(), 3, "no airwire is cleared");
}

/// Add a via explicitly assigned to the other accepted net inside the front zone, give that net
/// a class with a 600 um clearance, three times the board's, and set the zone's own minimum.
/// Returns the session and the via ID.
fn foreign_via_in_a_zone(zone_clearance_nm: Option<i64>) -> (Session, Uuid) {
    let mut s = fixture(Connection::Solid, 0);
    let zone = view(&s).zones()[0].id;
    let zone_net = view(&s).zones()[0].net;
    let foreign_pad = {
        let v = view(&s);
        obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(zone_net)).unwrap().object.name
    };
    let foreign = view(&s).net_class_target_for_copper(&foreign_pad).unwrap().unwrap();
    s.apply(crate::ADD_VIA, &json!({"at":{"x_nm":12_000_000,"y_nm":20_000_000},"target":foreign,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::net_classes::CREATE, &json!({"name":"Wide","rules":{"clearance_nm":600_000},"expected_revision":s.revision()})).unwrap();
    let class = s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "Wide").unwrap().id;
    s.apply(crate::nets::SET_CLASSES, &json!({"target":foreign,"classes":[class],"expected_revision":s.revision()})).unwrap();
    let options = Options { connection: Connection::Solid, clearance_nm: zone_clearance_nm, ..Options::default() };
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias()[0].id;
    (s, via)
}

/// An explicitly assigned via of another net gets the effective clearance from the zone's fill
/// on the zone layer: the larger of the board clearance, the via net's class and the zone's own
/// minimum. The fill has no copper inside that gap and has copper within 50 um beyond it.
#[test]
fn a_foreign_assigned_via_gets_the_effective_clearance_from_the_fill() {
    for (zone_clearance_nm, effective_nm) in [(None, 600_000), (Some(400_000), 600_000), (Some(800_000), 800_000)] {
        let (s, via) = foreign_via_in_a_zone(zone_clearance_nm);
        let v = view(&s);
        assert_eq!(v.effective_rules().values.clearance_nm, 200_000);
        let fill = compute(v).unwrap();
        assert!(fill.problems.is_empty(), "{:?}", fill.problems);
        let via = obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.object.name == via.to_string()).unwrap();
        assert_eq!(via.clearance_nm, 600_000);
        assert!(via.net.is_some() && via.net != Some(fill.zones[0].net));
        assert!(via.object.layers.contains(&fill.zones[0].layer));
        let islands = &fill.zones[0].islands;
        let within = |gap| islands.iter().any(|island| intersects_copper(&island.region, &via.object.contour, gap).unwrap());
        assert!(!within(effective_nm), "fill inside {effective_nm} nm of the via, zone minimum {zone_clearance_nm:?}");
        assert!(within(effective_nm + 50_000), "fill stays near the via, zone minimum {zone_clearance_nm:?}");
    }
}

/// Each stub and its assigned via reach a pad only through the zone. Completing a pending
/// slot and removing the pour both change the projection without an authored edit.
#[test]
fn inspection_pages_follow_fill_completion_and_removal() {
    let mut s = fixture(Connection::Solid, 0);
    let v = view(&s);
    let layer = v.zones()[0].layers[0];
    let pad = v.ratsnest().unwrap().lines[0].from.clone();
    let target = v.net_class_target_for_copper(&format!("{}:{}", pad.footprint, pad.pad.number.as_str())).unwrap().unwrap();
    for x_nm in [12_000_000, 18_000_000] {
        let at = Point { x_nm, y_nm: 20_000_000 };
        let end = Point { x_nm, y_nm: 21_000_000 };
        s.apply(crate::ADD_VIA, &json!({"at":at,"target":target,"expected_revision":s.revision()})).unwrap();
        s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[at,end],"expected_revision":s.revision()})).unwrap();
    }
    // Force a real summary continuation without adding thousands of copper objects.
    Arc::make_mut(s.project.as_mut().unwrap()).name = "x".repeat(262_144);
    let revision = s.revision();
    let mut job = s.prepare_zone_refill(&json!({})).unwrap();
    let pages = |connected: bool| {
        assert_eq!(s.revision(), revision);
        let mut page = s.inspect_page(&json!({"kind":"summary"})).unwrap();
        let summary = page["next_cursor"].clone();
        assert!(summary.is_object());
        let mut bytes = Vec::new();
        loop {
            let hex = page["chunk_hex"].as_str().unwrap();
            let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
            assert!(remainder.is_empty());
            bytes.extend(pairs.iter().map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()));
            if page["next_cursor"].is_null() {
                break;
            }
            page = s.inspect_page(&json!({"kind":"summary","cursor":page["next_cursor"]})).unwrap();
        }
        let inspection = s.inspect();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), inspection);
        // Assert the existing whole-project contract independently of the paged encoder.
        let board = &inspection["project"]["boards"][0];
        assert_eq!(board["vias"], json!(view(&s).inspect_vias()));
        for kind in ["tracks", "vias"] {
            let rows = board[kind].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|row| row["connected_to_pad"] == connected));
        }
        let routed = |kind: &str| {
            let first = s.inspect_page(&json!({"kind":kind,"page_size":1})).unwrap();
            let cursor = &first["next_cursor"];
            assert!(cursor.is_object());
            let second = s.inspect_page(&json!({"kind":kind,"cursor":cursor})).unwrap();
            assert_eq!(first["items"][0]["connected_to_pad"], connected);
            assert_eq!(second["items"][0]["connected_to_pad"], connected);
            cursor.clone()
        };
        [("summary", summary), ("track", routed("track")), ("via", routed("via"))]
    };
    let terminal = s.inspect_page(&json!({"kind":"terminal","page_size":1})).unwrap();
    assert!(terminal["next_cursor"].is_object());
    let mut previous = pages(false);
    for ready in [true, false] {
        if ready {
            assert!(job.step(1));
            assert!(job.take_result().unwrap().is_some());
        } else {
            s.unfill_zones(&json!({})).unwrap();
        }
        for (kind, cursor) in previous {
            assert!(
                matches!(s.inspect_page(&json!({"kind":kind,"cursor":cursor})), Err(CommandError::InvalidParams(message)) if message.contains("restart"))
            );
        }
        s.inspect_page(&json!({"kind":"terminal","cursor":terminal["next_cursor"]})).unwrap();
        previous = pages(ready);
    }
}

/// The shared route command replaces tracks atomically. Refill uses the resulting copper
/// and keeps an explicitly assigned plane via connected throughout the authored history.
#[test]
fn shove_through_a_pour_rebuilds_its_clearance_and_keeps_the_plane_connection() {
    use crate::board::route::{Mode, Outcome, Request};

    let mut s = fixture(Connection::Solid, 0);
    let v = view(&s);
    let target = v.target;
    let zone = v.zones()[0].clone();
    let at = |x, y| Point { x_nm: x, y_nm: y };
    let via_at = at(18_000_000, 20_000_000);
    let pad = v.ratsnest().unwrap().lines[0].from.clone();
    let pad_key = (pad.footprint, pad.pad.number.as_str().to_owned());
    let pad_address = format!("{}:{}", pad_key.0, pad_key.1);
    let via_target = v.net_class_target_for_copper(&pad_address).unwrap().unwrap();
    s.apply(crate::ADD_VIA, &json!({"at":via_at,"target":via_target,"expected_revision":s.revision()})).unwrap();
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":zone.layers[0],"width_nm":500_000,"points":[at(0,20_000_000),at(10_000_000,20_000_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    let original_track = view(&s).tracks()[0].id;
    let via = view(&s).vias()[0].id;
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let check_fill = |s: &Session| {
        let v = view(s);
        let filled = v.fill_for_check().unwrap();
        assert!(filled.problems.is_empty(), "{:?}", filled.problems);
        assert_eq!(filled.copper.vias[&via], filled.copper.pads[&pad_key]);
        for object in obstacles(v, &BoardGeometry::new(v)).unwrap().iter().filter(|o| o.net != Some(zone.net)) {
            let keepout = region(&object.object.contour, v.effective_rules().values.clearance_nm).unwrap();
            for island in &filled.zones[0].islands {
                assert!(clip(&island.region, &keepout, Operation::Intersection).unwrap().is_empty(), "clearance to {}", object.object.name);
            }
        }
        filled
    };
    let old_fill = check_fill(&s);
    let request = Request {
        head: at(2_000_000, 22_000_000),
        target: at(8_000_000, 20_100_000),
        origin: None,
        layer: zone.layers[0],
        width_nm: 250_000,
        posture: Default::default(),
        flipped: false,
        previous: Vec::new(),
        mode: Mode::Shove,
        merge_same_net: false,
        fixed: Vec::new(),
        replacements: Vec::new(),
        via_moves: Vec::new(),
    };
    let q = s.clearance_query_with_rules(target, &json!({})).unwrap();
    let plan = s.plan_route(&q, &request, Mode::Shove.default_probe_budget(), &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.replacements.iter().any(|replacement| replacement.track == original_track), "{plan:?}");
    assert!(Arc::ptr_eq(&old_fill, &view(&s).filled_zones().unwrap().unwrap()));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let revision = s.revision();
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":zone.layers[0],"width_nm":request.width_nm,"points":plan.points,"replacements":plan.replacements,"expected_revision":revision}),
    )
    .unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert!(!q.authority().is_current(&s));
    assert!(view(&s).filled_zones().is_none());
    let after = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let new_fill = check_fill(&s);
    assert!(!Arc::ptr_eq(&old_fill, &new_fill));
    s.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert!(view(&s).filled_zones().is_none());
    check_fill(&s);
    s.apply("edit.redo", &serde_json::Value::Null).unwrap();
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), after);
    assert!(view(&s).filled_zones().is_none());
    check_fill(&s);
}

#[test]
fn explicit_pour_changes_revoke_route_and_edit_sources_at_the_same_revision() {
    let s = fixture(Connection::Solid, 0);
    let target = view(&s).target;
    let query = s.clearance_query_with_rules(target, &json!({})).unwrap();
    let planning = s.route_planning(target).unwrap();
    let editing = s.copper_preparation(target).unwrap();
    let revision = s.revision();
    s.unfill_zones(&json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(!query.authority().is_current(&s));
    assert!(!planning.source().is_current(&s));
    assert!(!editing.source().is_current(&s));

    let query = s.clearance_query_with_rules(target, &json!({})).unwrap();
    let job = s.prepare_zone_refill(&json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(!query.authority().is_current(&s));
    assert!(job.source().is_current(&s));
}

/// Local thermal clipping keeps a spoke only if it can reach the original body. A foreign
/// keepout that blocks one direction and a neighboring pad's gap exercise both subtractions.
#[test]
fn local_thermal_calculation_matches_the_whole_plane_boolean() {
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    let stock = rect(0, 0, 10_000_000, 10_000_000);
    let foreign = vec![rect(5_800_000, 3_000_000, 6_000_000, 7_000_000)];
    let gaps = vec![rect(4_000_000, 4_000_000, 5_900_000, 6_000_000), rect(2_000_000, 4_000_000, 3_200_000, 6_000_000)];
    let spokes = [
        rect(3_500_000, 4_900_000, 5_000_000, 5_100_000),
        rect(4_900_000, 4_900_000, 5_700_000, 5_100_000),
        rect(4_900_000, 4_900_000, 5_100_000, 10_300_000),
        rect(2_500_000, 4_900_000, 4_500_000, 5_100_000),
        rect(5_100_000, 4_500_000, 5_950_000, 4_700_000),
        rect(5_100_000, 5_300_000, 6_300_000, 5_500_000),
    ];
    let base = clip(&stock, &Regions::union_all(&foreign).unwrap(), Operation::Difference).unwrap();
    let body = clip(&base, &Regions::union_all(&gaps).unwrap(), Operation::Difference).unwrap();
    let accepted: Vec<_> = spokes
        .iter()
        .map(|s| clip(s, &base, Operation::Intersection).unwrap())
        .filter(|s| !clip(s, &body, Operation::Intersection).unwrap().is_empty())
        .collect();
    let expected = clip(&body, &Regions::union_all(&accepted).unwrap(), Operation::Union).unwrap();
    let mut keepouts = cuts::Cuts::new(foreign);
    // Spokes 0..3 and 4..6 belong to the pad at (5, 5) mm; spoke 3 belongs to the pad at (2.6, 5) mm.
    let bodies = [rect(4_800_000, 4_800_000, 5_200_000, 5_200_000), rect(2_400_000, 4_800_000, 2_800_000, 5_200_000)];
    let candidates = spokes.into_iter().zip([0, 0, 0, 1, 0, 0]).map(|(spoke, pad)| (pad, Ok(spoke)));
    let (remaining, reached) = cuts::thermal_gaps(Some(&stock), &keepouts, gaps, &bodies, candidates, None).unwrap();
    // West and north spokes leave the first gap; east ends inside it; the two extra spokes are blocked or severed by foreign copper.
    assert_eq!(reached, vec![2, 1]);
    keepouts.shapes.extend(remaining);
    let found = Cuts::new(keepouts.shapes).subtract(stock, None).unwrap();
    for (a, b) in [(&expected, &found), (&found, &expected)] {
        assert!(clip(a, b, Operation::Difference).unwrap().is_empty());
    }
}

/// A track reaching through a zone edge must leave the interior hole batch intact.
#[test]
fn boundary_cut_preserves_the_separate_interior_holes() {
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    let stock = rect(0, 0, 25_000_000, 8_000_000);
    let centers: Vec<_> = (1..=20).map(|i| [i * 1_000_000, 2_000_000]).collect();
    let mut holes: Vec<_> = centers.iter().map(|center| Regions::circle(*center, 500_000).unwrap()).collect();
    holes.push(rect(22_000_000, -1_000_000, 24_000_000, 3_000_000));
    let expected = clip(&stock, &Regions::union_all(&holes).unwrap(), Operation::Difference).unwrap();
    let found = Cuts::new(holes).subtract(stock, None).unwrap();
    assert!((found.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 100.);
    assert_eq!(found.contains([23_000_000, 2_000_000]).unwrap(), Some(false));
    assert_eq!(found.contains([23_000_000, 4_000_000]).unwrap(), Some(true));
    for center in centers {
        assert_eq!(found.contains(center).unwrap(), Some(false));
    }
}

/// Two disjoint cutters can have overlapping envelopes after their local union.
/// Their exact subtraction and an outline-crossing cut must leave the independent
/// holes on the large-face path, including when the remaining plane has two islands.
#[test]
fn complex_clearance_does_not_send_all_the_planes_holes_through_the_boolean_budget() {
    let stock = Regions::polygon(&[[0, 0], [20_000_000, 0], [20_000_000, 11_000_000], [0, 11_000_000]]).unwrap();
    let pad = Regions::rounded_core(&[[0, 0], [150_000, 0], [150_000, 150_000], [0, 150_000]], 25_000.).unwrap();
    let mut cuts: Vec<_> = (0..1050).map(|i| pad.place_profile([500_000 + (i % 50) * 300_000, 500_000 + (i / 50) * 300_000]).unwrap()).collect();
    cuts.push(
        Regions::polygon(&[
            [16_000_000, 7_000_000],
            [18_000_000, 7_000_000],
            [18_000_000, 7_300_000],
            [16_300_000, 7_300_000],
            [16_300_000, 9_000_000],
            [16_000_000, 9_000_000],
        ])
        .unwrap(),
    );
    cuts.push(Regions::polygon(&[[16_600_000, 7_600_000], [17_000_000, 7_600_000], [17_000_000, 8_000_000], [16_600_000, 8_000_000]]).unwrap());
    cuts.push(Regions::polygon(&[[15_500_000, -1_000_000], [15_650_000, -1_000_000], [15_650_000, 12_000_000], [15_500_000, 12_000_000]]).unwrap());

    let material = Cuts::new(cuts).subtract(stock, None).unwrap();
    assert_eq!(material.region_count(), 2);
    for point in [[550_000, 550_000], [16_150_000, 8_000_000], [16_800_000, 7_800_000], [15_600_000, 5_000_000]] {
        assert_eq!(material.contains(point).unwrap(), Some(false));
    }
    assert_eq!(material.contains([17_100_000, 8_000_000]).unwrap(), Some(true));
    for island in material.islands() {
        assert!(!island.display_mesh(5_000).unwrap().triangles.is_empty());
    }
}

/// Two Board Outline rectangles of equal size, one around every fixture footprint and one empty,
/// under one zone of a pad's net. The zone fills one island on each.
pub(super) fn two_islands(remove_unconnected_islands: bool) -> Session {
    let mut s = routed_fixture();
    super::super::drc::tests::outline(&mut s);
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer":outline,"points":[p(35_000_000,-5_000_000),p(65_000_000,-5_000_000),p(65_000_000,35_000_000),p(35_000_000,35_000_000)],"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layer = copper_layers(&s)[0];
    let points = [[-5_000_000, -5_000_000], [65_000_000, -5_000_000], [65_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { connection: Connection::Solid, remove_unconnected_islands, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":layer,"target":target,"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
    s
}

/// Connection removal drops the island that touches none of the zone net's copper, keeps an
/// island of the same size that does, and reports the removed island with its reason.
#[test]
fn unconnected_island_removal_keeps_a_connected_island_of_the_same_size() {
    let kept = compute(view(&two_islands(false))).unwrap();
    assert_eq!(kept.zones[0].islands.len(), 2);
    assert!(kept.zones[0].removed.is_empty());
    assert_eq!(kept.zones[0].islands.iter().filter(|island| island.contacts.is_empty()).count(), 1);
    for (index, island) in kept.zones[0].islands.iter().enumerate() {
        let component = kept.island_component(0, index);
        if island.contacts.is_empty() {
            assert_eq!(component, Some(IslandComponent::Floating(0)));
        } else {
            let Some(IslandComponent::Copper(id)) = component else { panic!("Expected canonical copper group") };
            assert!(island.contacts.iter().all(|node| kept.members[id].contains(node)));
        }
    }

    let s = two_islands(true);
    let target = view(&s).target;
    let filled = compute(view(&s)).unwrap();
    let zone = &filled.zones[0];
    assert_eq!(zone.islands.len(), 1);
    assert!(!zone.islands[0].contacts.is_empty());
    assert!(matches!(filled.island_component(0, 0), Some(IslandComponent::Copper(_))));
    assert_eq!(filled.island_component(0, 1), None, "removed islands have no component witness");
    let connected = zone.islands[0].region.bounds_nm().unwrap();
    assert!(connected[2] < 30_000_000.0, "{connected:?}");
    assert_eq!(zone.dropped, 1);
    let [removed] = zone.removed.as_slice() else { panic!("{:?}", zone.removed) };
    assert_eq!(removed.reason, RemovalReason::Unconnected);
    assert!(removed.bounds_nm[0] > 30_000_000.0, "{removed:?}");
    assert!(removed.area_nm2 >= zone.islands[0].region.area().unwrap().value_nm2);
    assert!(filled.problems.is_empty(), "{:?}", filled.problems);

    let mut s = s;
    let inspected = s.execute(super::REFILL_ZONES, &json!({"board":target.board})).unwrap();
    let report = &inspected["zone_fill"]["result"]["zones"][0];
    assert_eq!(report["islands"], 1);
    assert_eq!(report["dropped"], 1);
    assert_eq!(report["removed"][0]["reason"], "unconnected");
    assert_eq!(report["removed"][0]["bounds_nm"], json!(removed.bounds_nm));
}

/// Minimum-area removal now reports each removed island with its reason.
#[test]
fn minimum_area_removal_reports_each_removed_island() {
    let filled = compute(view(&fixture(Connection::Solid, 5_000_000_000_000_000))).unwrap();
    let zone = &filled.zones[0];
    assert!(zone.islands.is_empty());
    assert_eq!(zone.removed.len(), zone.dropped);
    assert!(zone.removed.iter().all(|removed| removed.reason == RemovalReason::MinimumArea && removed.area_nm2 > 0.0));
}

/// The browser worker carries the removal report and refuses one that disagrees with its count.
#[test]
fn worker_transport_carries_and_checks_the_removal_report() {
    let s = two_islands(true);
    let mut job = s.prepare_zone_fill(view(&s).target, false).unwrap();
    let request = job.worker_request().unwrap();
    let response = super::worker::execute(&request);
    let filled = job.accept_worker_response(&response).unwrap().unwrap();
    assert_eq!(filled.zones[0].removed, compute(view(&s)).unwrap().zones[0].removed);
    let mut wrong: serde_json::Value = serde_json::from_str(&response).unwrap();
    wrong["result"]["Ok"]["zones"][0]["removed"] = json!([]);
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let _ = job.worker_request().unwrap();
    assert!(job.accept_worker_response(&wrong.to_string()).unwrap_err().contains("removal report"));
}

/// All saves use the current format and record the policy even when off. Older boards
/// load with the policy off and migrate on save without changing their zone behavior.
#[test]
fn island_policy_storage_round_trips_and_is_refused_in_other_formats() {
    use crate::persistence::{decode_documents, encode_documents};
    let board_path = crate::persistence::test_board_path;
    let no_zones = encode_documents(routed_fixture().snapshot().unwrap()).unwrap();
    let no_zones_board: serde_json::Value = serde_json::from_slice(&no_zones[&board_path(&no_zones)]).unwrap();
    assert_eq!(no_zones_board["format"], "pcbcraft-board/59");
    assert!(no_zones_board.get("zones").is_none());
    assert_eq!(encode_documents(decode_documents(&no_zones).unwrap()).unwrap(), no_zones);

    let mut s = two_islands(false);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = board_path(&plain);
    let plain_board: serde_json::Value = serde_json::from_slice(&plain[&path]).unwrap();
    assert_eq!(plain_board["format"], "pcbcraft-board/59");
    assert_eq!(plain_board["zones"][0]["options"]["remove_unconnected_islands"], false);
    assert_eq!(encode_documents(decode_documents(&plain).unwrap()).unwrap(), plain);

    for format in ["pcbcraft-board/43", "pcbcraft-board/42", "pcbcraft-board/20"] {
        let mut legacy = plain.clone();
        let mut old_board = plain_board.clone();
        old_board["format"] = json!(format);
        legacy.insert(path.clone(), serde_json::to_vec(&old_board).unwrap());
        assert!(decode_documents(&legacy).unwrap_err().contains("forbidden in earlier formats"));
        old_board["zones"][0]["options"].as_object_mut().unwrap().remove("remove_unconnected_islands");
        legacy.insert(path.clone(), serde_json::to_vec(&old_board).unwrap());
        let reopened = decode_documents(&legacy).unwrap();
        assert!(!reopened.board.zones[0].options.remove_unconnected_islands);
        let target = reopened.board_target().unwrap();
        assert_eq!(compute(reopened.board_view(target).unwrap()).unwrap().zones[0].islands.len(), 2);
        assert_eq!(encode_documents(reopened).unwrap(), plain);
    }

    let zone = view(&s).zones()[0].clone();
    let options = Options { remove_unconnected_islands: true, ..zone.options };
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":s.revision()})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/59");
    assert_eq!(board["zones"][0]["options"]["remove_unconnected_islands"], true);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.zones[0].options.remove_unconnected_islands);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let mut older = saved.clone();
    let mut older_board = board.clone();
    older_board["format"] = json!("pcbcraft-board/43");
    older.insert(path.clone(), serde_json::to_vec(&older_board).unwrap());
    assert!(decode_documents(&older).unwrap_err().contains("forbidden in earlier formats"));
    let mut incomplete = plain;
    let mut incomplete_board = plain_board;
    incomplete_board["zones"][0]["options"].as_object_mut().unwrap().remove("remove_unconnected_islands");
    incomplete.insert(path, serde_json::to_vec(&incomplete_board).unwrap());
    assert!(decode_documents(&incomplete).unwrap_err().contains("required in pcbcraft-board/59"));
}

/// Set the first zone's options through the zone command, as the zone panel does.
fn set_zone_options(s: &mut Session, options: Options) -> Result<u64, crate::CommandError> {
    let zone = view(s).zones()[0].id;
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()}))
}

/// The unconnected-island area limit removes only an unconnected island smaller than the limit.
/// A connected island below the same limit is kept, and an unconnected island at or above it
/// stays too.
#[test]
fn unconnected_island_area_limit_removes_only_small_unconnected_islands() {
    let unfiltered = compute(view(&two_islands(false))).unwrap();
    let area = |connected: bool| {
        let island = unfiltered.zones[0].islands.iter().find(|island| island.contacts.is_empty() != connected).unwrap();
        island.region.area().unwrap().value_nm2
    };
    let (connected, unconnected) = (area(true), area(false));

    // Above both islands: only the unconnected one goes, however small the connected one is.
    let mut s = two_islands(false);
    let limit = connected.max(unconnected).ceil() as u64 + 1;
    let options = view(&s).zones()[0].options.clone();
    set_zone_options(&mut s, Options { min_unconnected_island_area_nm2: limit, ..options.clone() }).unwrap();
    let filled = compute(view(&s)).unwrap();
    let zone = &filled.zones[0];
    let [kept] = zone.islands.as_slice() else { panic!("{} islands", zone.islands.len()) };
    assert!(!kept.contacts.is_empty(), "the connected island stays");
    assert!(kept.region.area().unwrap().value_nm2 < limit as f64, "the kept island is below the limit");
    assert_eq!(zone.dropped, 1);
    let [removed] = zone.removed.as_slice() else { panic!("{:?}", zone.removed) };
    assert_eq!(removed.reason, RemovalReason::Unconnected);
    assert!((removed.area_nm2 - unconnected).abs() < 1.0, "{removed:?} vs {unconnected}");
    assert!(filled.problems.is_empty(), "{:?}", filled.problems);

    // At the unconnected island's own area (rounded down) nothing is below the limit.
    set_zone_options(&mut s, Options { min_unconnected_island_area_nm2: unconnected.floor() as u64, ..options.clone() }).unwrap();
    let filled = compute(view(&s)).unwrap();
    assert_eq!(filled.zones[0].islands.len(), 2);
    assert!(filled.zones[0].removed.is_empty());

    // The removal policy and the limit cannot be combined; out-of-range limits are refused.
    for refused in [
        Options { remove_unconnected_islands: true, min_unconnected_island_area_nm2: 1, ..options.clone() },
        Options { min_unconnected_island_area_nm2: super::super::zones::MAX_ISLAND_AREA_NM2 + 1, ..options.clone() },
    ] {
        let revision = s.revision();
        assert!(set_zone_options(&mut s, refused).is_err());
        assert_eq!(s.revision(), revision);
    }
    set_zone_options(&mut s, Options { min_unconnected_island_area_nm2: super::super::zones::MAX_ISLAND_AREA_NM2, ..options }).unwrap();
}

const REFERENCE_INTENT_ERROR: &str =
    "reference_intent requires board format 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101 or 102";

/// Only a zone with the unconnected-island area limit needs board format 73. Clearing the limit
/// or undoing it restores the earlier bytes. Earlier headers refuse the field, format 73
/// requires it, format 82 also requires a minimum width or driving relation, and a later format is refused as newer.
#[test]
fn unconnected_island_area_limit_selects_its_board_format() {
    use crate::persistence::{decode_documents, encode_documents, has_current_write_formats};
    let mut s = two_islands(false);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    let text = |documents: &crate::persistence::Documents| String::from_utf8(documents[&path].clone()).unwrap();
    assert!(text(&plain).starts_with("{\n  \"format\": \"pcbcraft-board/59\""), "{}", text(&plain));
    assert!(!text(&plain).contains("min_unconnected_island_area_nm2"));

    let options = view(&s).zones()[0].options.clone();
    set_zone_options(&mut s, Options { min_unconnected_island_area_nm2: 2_000_000_000_000, ..options.clone() }).unwrap();
    let limited = encode_documents(s.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&limited[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/73");
    assert_eq!(board["zones"][0]["options"]["min_unconnected_island_area_nm2"], 2_000_000_000_000u64);
    assert_eq!(board["zones"][0]["options"]["remove_unconnected_islands"], false);
    let reopened = decode_documents(&limited).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_unconnected_island_area_nm2, 2_000_000_000_000);
    assert!(has_current_write_formats(&limited, &reopened));
    assert!(!has_current_write_formats(&plain, &reopened), "a board with the limit needs the newer header");
    assert_eq!(encode_documents(reopened).unwrap(), limited);

    let with_header = |documents: &crate::persistence::Documents, from: &str, to: &str| {
        let mut documents = documents.clone();
        let edited = text(&documents).replacen(&format!("\"format\": \"{from}\""), &format!("\"format\": \"{to}\""), 1);
        documents.insert(path.clone(), edited.into_bytes());
        documents
    };
    for header in ["pcbcraft-board/59", "pcbcraft-board/61"] {
        let error = decode_documents(&with_header(&limited, "pcbcraft-board/73", header)).err().unwrap();
        assert!(error.contains("min_unconnected_island_area_nm2 requires board format 73"), "{header}: {error}");
    }
    // These headers fail their own record requirements first; none may accept the field.
    for header in ["pcbcraft-board/43", "pcbcraft-board/68", "pcbcraft-board/71"] {
        assert!(decode_documents(&with_header(&limited, "pcbcraft-board/73", header)).is_err(), "{header}");
    }
    let error = decode_documents(&with_header(&plain, "pcbcraft-board/59", "pcbcraft-board/73")).err().unwrap();
    assert!(error.contains("board format 73 requires a zone with min_unconnected_island_area_nm2"), "{error}");
    let mut zero = limited.clone();
    zero.insert(
        path.clone(),
        text(&limited).replacen("\"min_unconnected_island_area_nm2\":2000000000000", "\"min_unconnected_island_area_nm2\":0", 1).into_bytes(),
    );
    assert_ne!(zero, limited);
    assert!(decode_documents(&zero).err().unwrap().contains("must be omitted when 0"));
    let mut combined = limited.clone();
    combined
        .insert(path.clone(), text(&limited).replacen("\"remove_unconnected_islands\":false", "\"remove_unconnected_islands\":true", 1).into_bytes());
    assert_ne!(combined, limited);
    assert!(decode_documents(&combined).err().unwrap().contains("unconnected island area limit must be 0"));
    let error = decode_documents(&with_header(&limited, "pcbcraft-board/73", "pcbcraft-board/82")).err().unwrap();
    assert!(error.contains("board format 82 requires a zone minimum width"), "{error}");
    // Format 83 is the readable reference-intent header; without reference records it refuses
    // on its own gate, so the newer-release probe uses 103.
    let error = decode_documents(&with_header(&limited, "pcbcraft-board/73", "pcbcraft-board/83")).err().unwrap();
    assert!(error.contains(REFERENCE_INTENT_ERROR), "{error}");
    let error = decode_documents(&with_header(&limited, "pcbcraft-board/73", "pcbcraft-board/103")).err().unwrap();
    assert!(error.contains("saved by a newer PCBCraft in format pcbcraft-board/103"), "{error}");
    // Format 81 also requires a multi-layer zone, which this board lacks.
    let error = decode_documents(&with_header(&limited, "pcbcraft-board/73", "pcbcraft-board/81")).err().unwrap();
    assert!(error.contains("board format 81 requires a zone on several copper layers"), "{error}");

    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    s.apply("edit.redo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), limited);
    set_zone_options(&mut s, options).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
}

/// A multi-layer zone with an unconnected-island area limit saves as format 81 and reopens with
/// both. Formats 73 and 70 each refuse one of the two records, and 79 refuses the board. Returning the zone to one
/// layer restores the format 73 bytes, and clearing the limit on the multi-layer zone writes
/// format 70; Undo restores the format 81 bytes.
#[test]
fn unconnected_island_area_limit_with_a_multi_layer_zone_selects_format_81() {
    use crate::persistence::{decode_documents, encode_documents, has_current_write_formats};
    let mut s = two_islands(false);
    let options = view(&s).zones()[0].options.clone();
    set_zone_options(&mut s, Options { min_unconnected_island_area_nm2: 2_000_000_000_000, ..options.clone() }).unwrap();
    let limited = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&limited);
    let text = |documents: &crate::persistence::Documents| String::from_utf8(documents[&path].clone()).unwrap();
    assert!(text(&limited).starts_with("{\n  \"format\": \"pcbcraft-board/73\""), "{}", text(&limited));

    let zone = view(&s).zones()[0].id;
    let mut layers = copper_layers(&s);
    layers.sort();
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"layers":layers,"expected_revision":s.revision()})).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&both[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/81");
    assert_eq!(board["zones"][0]["layers"], json!(layers));
    assert_eq!(board["zones"][0]["options"]["min_unconnected_island_area_nm2"], 2_000_000_000_000u64);
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(reopened.board.zones[0].layers, layers);
    assert_eq!(reopened.board.zones[0].options.min_unconnected_island_area_nm2, 2_000_000_000_000);
    assert!(has_current_write_formats(&both, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), both);

    let with_header = |to: &str| {
        let mut documents = both.clone();
        documents.insert(path.clone(), text(&both).replacen("\"format\": \"pcbcraft-board/81\"", &format!("\"format\": \"{to}\""), 1).into_bytes());
        documents
    };
    assert!(decode_documents(&with_header("pcbcraft-board/73")).err().unwrap().contains("a zone layers list requires board format 70, 75 or 79–102"));
    assert!(decode_documents(&with_header("pcbcraft-board/70")).err().unwrap().contains(
        "min_unconnected_island_area_nm2 requires board format 73, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102"
    ));
    // Format 79 refuses this board earlier, for lacking matching groups or a mask entry.
    assert!(decode_documents(&with_header("pcbcraft-board/79")).is_err());
    // Format 82 accepts both records but requires a zone minimum width or a driving relation,
    // which this board lacks.
    let error = decode_documents(&with_header("pcbcraft-board/82")).err().unwrap();
    assert!(error.contains("board format 82 requires a zone minimum width"), "{error}");
    // Format 83 is the readable reference-intent header and refuses on its own gate; the
    // newer-release probe sits above the reader ceiling at 103.
    let error = decode_documents(&with_header("pcbcraft-board/83")).err().unwrap();
    assert!(error.contains(REFERENCE_INTENT_ERROR), "{error}");
    let error = decode_documents(&with_header("pcbcraft-board/103")).err().unwrap();
    assert!(error.contains("saved by a newer PCBCraft in format pcbcraft-board/103; this version reads formats up to pcbcraft-board/102"), "{error}");

    // Back to one layer: format 73 and its earlier bytes.
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"layers":[copper_layers(&s)[0]],"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), limited);
    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);

    // Clearing the limit keeps the multi-layer zone, so the board drops to format 70.
    set_zone_options(&mut s, options).unwrap();
    let layered = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(text(&layered).starts_with("{\n  \"format\": \"pcbcraft-board/70\""), "{}", text(&layered));
    assert!(!text(&layered).contains("min_unconnected_island_area_nm2"));
    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);
}

/// A zone minimum width together with an unconnected-island area limit saves as format 82 and
/// reopens with both, whether they are on one zone or on a multi-layer zone. Each option alone
/// keeps its own format (69 or 73, and 81 with a multi-layer zone), and clearing either one
/// restores those bytes. Formats 69, 73, 75 and 81 each refuse one of the two records, format 80
/// requires a driving relation, and format 82 requires both options (or the limit with a driving
/// relation).
#[test]
fn minimum_width_with_an_unconnected_island_area_limit_selects_format_82() {
    use crate::persistence::{decode_documents, encode_documents, has_current_write_formats};
    let mut s = two_islands(false);
    let options = view(&s).zones()[0].options.clone();
    let format = |documents: &crate::persistence::Documents| {
        let path = crate::persistence::test_board_path(documents);
        serde_json::from_slice::<serde_json::Value>(&documents[&path]).unwrap()["format"].as_str().unwrap().to_owned()
    };
    let save = |s: &Session| encode_documents(s.snapshot().unwrap()).unwrap();

    let widened = Options { min_width_nm: 150_000, ..options.clone() };
    set_zone_options(&mut s, widened.clone()).unwrap();
    let width_only = save(&s);
    assert_eq!(format(&width_only), "pcbcraft-board/69");
    let limited = Options { min_unconnected_island_area_nm2: 2_000_000_000_000, ..options.clone() };
    set_zone_options(&mut s, limited.clone()).unwrap();
    let limit_only = save(&s);
    assert_eq!(format(&limit_only), "pcbcraft-board/73");

    set_zone_options(&mut s, Options { min_width_nm: 150_000, ..limited.clone() }).unwrap();
    let both = save(&s);
    let path = crate::persistence::test_board_path(&both);
    let text = |documents: &crate::persistence::Documents| String::from_utf8(documents[&path].clone()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&both[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/82");
    assert_eq!(board["zones"][0]["options"]["min_width_nm"], 150_000);
    assert_eq!(board["zones"][0]["options"]["min_unconnected_island_area_nm2"], 2_000_000_000_000u64);
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    assert_eq!(reopened.board.zones[0].options.min_unconnected_island_area_nm2, 2_000_000_000_000);
    assert!(has_current_write_formats(&both, &reopened));
    assert!(!has_current_write_formats(&limit_only, &reopened), "a board with both options needs format 82");
    assert_eq!(encode_documents(reopened).unwrap(), both);

    let with_header = |documents: &crate::persistence::Documents, to: &str| {
        let mut documents = documents.clone();
        let from = format!("\"format\": \"{}\"", format(&documents));
        let edited = text(&documents).replacen(&from, &format!("\"format\": \"{to}\""), 1);
        documents.insert(path.clone(), edited.into_bytes());
        decode_documents(&documents).err().unwrap_or_default()
    };
    for header in ["pcbcraft-board/69", "pcbcraft-board/75"] {
        let error = with_header(&both, header);
        assert!(
            error.contains(
                "min_unconnected_island_area_nm2 requires board format 73, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102"
            ),
            "{header}: {error}"
        );
    }
    let error = with_header(&both, "pcbcraft-board/73");
    assert!(error.contains("minimum width requires board format 69, 75, 80 or 82–102"), "{error}");
    // Format 81 refuses this board first for lacking a multi-layer zone; it never accepts a width.
    assert!(!with_header(&both, "pcbcraft-board/81").is_empty());
    // Format 80 accepts the width but requires a driving relation and refuses the limit.
    assert!(
        with_header(&both, "pcbcraft-board/80").contains(
            "driving relations require board format 80, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100, 101 or 102"
        )
    );
    assert!(with_header(&width_only, "pcbcraft-board/82").contains("board format 82 requires a zone with min_unconnected_island_area_nm2"));
    assert!(with_header(&limit_only, "pcbcraft-board/82").contains("board format 82 requires a zone minimum width"));
    // Format 83 is the readable reference-intent header and refuses on its own gate; the
    // newer-release probe sits above the reader ceiling at 103.
    let error = with_header(&both, "pcbcraft-board/83");
    assert!(error.contains(REFERENCE_INTENT_ERROR), "{error}");
    let error = with_header(&both, "pcbcraft-board/103");
    assert!(error.contains("saved by a newer PCBCraft in format pcbcraft-board/103; this version reads formats up to pcbcraft-board/102"), "{error}");

    // A multi-layer zone keeps format 82; without the width it is format 81.
    let zone = view(&s).zones()[0].id;
    let mut layers = copper_layers(&s);
    layers.sort();
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"layers":layers,"expected_revision":s.revision()})).unwrap();
    let layered = save(&s);
    let board: serde_json::Value = serde_json::from_slice(&layered[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/82");
    assert_eq!(board["zones"][0]["layers"], json!(layers));
    let reopened = decode_documents(&layered).unwrap();
    assert_eq!(reopened.board.zones[0].layers, layers);
    assert_eq!(encode_documents(reopened).unwrap(), layered);
    assert!(with_header(&layered, "pcbcraft-board/81").contains("minimum width requires board format 69, 75, 80 or 82–102"));
    assert!(with_header(&layered, "pcbcraft-board/75").contains(
        "min_unconnected_island_area_nm2 requires board format 73, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101 or 102"
    ));
    set_zone_options(&mut s, limited.clone()).unwrap();
    assert_eq!(format(&save(&s)), "pcbcraft-board/81");
    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(save(&s), layered);
    s.apply("edit.undo", &json!(null)).unwrap();
    assert_eq!(save(&s), both);

    // Clearing either option restores that option's own bytes.
    set_zone_options(&mut s, widened).unwrap();
    assert_eq!(save(&s), width_only);
    s.apply("edit.undo", &json!(null)).unwrap();
    set_zone_options(&mut s, limited).unwrap();
    assert_eq!(save(&s), limit_only);
    set_zone_options(&mut s, options).unwrap();
    assert_eq!(format(&save(&s)), "pcbcraft-board/59");
}

/// A pour clears unknown arcs on its layer and keeps same-net arc membership through the worker.
#[test]
fn circular_copper_refills_with_clearance_and_matching_worker_contacts() {
    use super::super::arc::{ArcTrack, Direction, SET_ARCS};

    let mut s = fixture(Connection::Solid, 0);
    let [front, back] = copper_layers(&s).try_into().unwrap();
    let anchor = view(&s).ratsnest().unwrap().lines[0].from.clone();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = |id, layer, start: Point| ArcTrack {
        id: Uuid::from_u128(id),
        layer,
        width_nm: 200_000,
        center: p(start.x_nm, start.y_nm + 2_000_000),
        start,
        end: p(start.x_nm + 2_000_000, start.y_nm + 2_000_000),
        direction: Direction::Clockwise,
    };
    let own = arc(1, front, anchor.position);
    let foreign = arc(2, front, p(8_000_000, 12_000_000));
    let opposite = arc(3, back, p(14_000_000, 12_000_000));
    let target = view(&s).target;
    s.apply(SET_ARCS, &json!({"arcs":[own,foreign,opposite],"board":target.board,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let native = compute(v).unwrap();
    let area_has = |at| native.zones[0].islands.iter().any(|island| island.region.contains(at).unwrap() == Some(true));
    let pad = (anchor.footprint.clone(), anchor.pad.number.as_str().to_owned());
    assert_eq!(native.copper.arcs[&Uuid::from_u128(1)], native.copper.pads[&pad]);
    let own_node = super::super::track::lands(v).len() + v.tracks().len() + v.vias().len();
    assert!(native.zones[0].islands.iter().any(|island| island.contacts.contains(&own_node)));
    assert_ne!(native.copper.arcs[&Uuid::from_u128(2)], native.copper.pads[&pad]);
    assert!(!area_has([8_000_000, 12_000_000]));
    assert!(!area_has([8_000_000, 11_800_000]));
    assert!(area_has([8_000_000, 11_600_000]));
    assert!(area_has([14_000_000, 12_000_000]));
    let mut job = s.prepare_zone_fill(target, true).unwrap();
    let request = job.worker_request().unwrap();
    let response = super::worker::execute(&request);
    let accepted = job.accept_worker_response(&response).unwrap().unwrap();
    assert_eq!(accepted.copper, native.copper);
    assert!(accepted.connectivity().eq(native.connectivity()));
    assert_eq!(accepted.zones[0].islands[0].contacts, native.zones[0].islands[0].contacts);
    let mut corrupted: serde_json::Value = serde_json::from_str(&response).unwrap();
    corrupted["result"]["Ok"]["arcs"] = json!({});
    let mut job = s.prepare_zone_fill(target, true).unwrap();
    let _ = job.worker_request().unwrap();
    assert!(job.accept_worker_response(&corrupted.to_string()).is_err());
    let revision = s.revision();
    let poured = s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(poured["zone_fill"]["result"]["state"], "ready");
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert_eq!(s.execute(INSPECT_FILL, &json!({})).unwrap()["zone_fill"]["result"]["state"], "unfilled");
    assert_eq!(revision, s.revision());
}

/// Board checks use the retained curved clearance cut, including when zone diagnostics
/// are calculated in the browser worker under a stricter request rule.
#[test]
fn stricter_zone_clearance_reports_curved_copper_in_native_and_worker_checks() {
    use super::super::{
        arc::{ArcTrack, Direction, SET_ARCS},
        drc::CHECK_DESIGN,
        zones::SET_ZONE,
    };

    let mut s = fixture(Connection::Solid, 0);
    let board = view(&s).target.board;
    let zone = &view(&s).zones()[0];
    let zone_id = zone.id;
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = ArcTrack {
        id: Uuid::from_u128(1),
        layer: zone.layers[0],
        width_nm: 200_000,
        center: point(8_000_000, 14_000_000),
        start: point(8_000_000, 12_000_000),
        end: point(10_000_000, 14_000_000),
        direction: Direction::Clockwise,
    };
    let pair = json!([zone_id.to_string(), arc.id.to_string()]);
    // The zone approaches the middle of the sweep and is over 1 mm from both endpoint centers.
    let points = [point(9_200_000, 11_800_000), point(9_800_000, 11_800_000), point(9_800_000, 12_800_000), point(9_200_000, 12_800_000)];
    s.apply(SET_ZONE, &json!({"zone":zone_id, "points":points, "expected_revision":s.revision()})).unwrap();
    s.apply(SET_ARCS, &json!({"board":board, "arcs":[arc], "expected_revision":s.revision()})).unwrap();

    let params = json!({"clearance_nm":500_000});
    let mut job = s.design_check_job(&params).unwrap();
    let request = job.browser_zone_request().unwrap().unwrap();
    job.accept_browser_zones(&super::worker::execute(&request)).unwrap();
    while !job.step(7) {}

    let arc_zone_clearance = |report: &serde_json::Value| {
        assert!(report["counts"]["unsupported_geometry"].is_null(), "{report:#}");
        assert!(report["counts"]["zone_fill_unavailable"].is_null(), "{report:#}");
        report["violations"].as_array().unwrap().iter().any(|finding| finding["kind"] == "clearance" && finding["items"] == pair)
    };
    let normal = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert!(!arc_zone_clearance(&normal["design_check"]), "{normal:#}");
    let stricter = s.execute(CHECK_DESIGN, &params).unwrap();
    let report = &stricter["design_check"];
    assert!(arc_zone_clearance(report), "{report:#}");
    assert_eq!(json!(job.take_report().unwrap()), *report);
}

/// Adding a drawing arc preserves the explicit board/59 zone policy in the new envelope.
#[test]
fn curved_board_round_trip_retains_required_island_policy() {
    use crate::persistence::{decode_documents, encode_documents, test_board_path};

    let mut s = two_islands(true);
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer":layer,"points":[p(5_000_000,0),p(0,5_000_000)],"closed":false,
            "arcs":[{"edge":0,"center":p(0,0),"direction":"clockwise"}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let mut board: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/85");
    assert_eq!(board["zones"][0]["options"]["remove_unconnected_islands"], true);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.zones[0].options.remove_unconnected_islands);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    board["zones"][0]["options"].as_object_mut().unwrap().remove("remove_unconnected_islands");
    let mut incomplete = saved;
    incomplete.insert(path, serde_json::to_vec(&board).unwrap());
    assert!(decode_documents(&incomplete).unwrap_err().contains("remove_unconnected_islands is required"));
}

/// A zone minimum width on a board with a curved drawing is written in format 85, which keeps
/// the width through a round trip; without the drawing the same board is format 69.
#[test]
fn curved_board_keeps_a_zone_minimum_width_in_format_85() {
    use crate::persistence::{decode_documents, encode_documents, test_board_path};

    let mut s = two_islands(false);
    let zone = view(&s).zones()[0].clone();
    let options = Options { min_width_nm: 150_000, ..zone.options.clone() };
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":s.revision()})).unwrap();
    let flat = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&flat);
    let board: serde_json::Value = serde_json::from_slice(&flat[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/69");

    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer":layer,"points":[p(5_000_000,0),p(0,5_000_000)],"closed":false,
            "arcs":[{"edge":0,"center":p(0,0),"direction":"clockwise"}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/85");
    assert_eq!(board["zones"][0]["options"]["min_width_nm"], 150_000);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// Boards combining circular copper tracks with curved drawings refill across native and
/// worker codecs, whether the curved drawing is artwork or a Board Outline cut-out.
#[test]
fn curved_drawings_and_circular_copper_refill_parity() {
    use super::super::arc::{ArcTrack, SET_ARCS};
    use crate::persistence::{encode_documents, test_board_path};

    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let add_foreign_arc = |s: &mut Session| {
        let [front, _] = copper_layers(s).try_into().unwrap();
        let target = view(s).target;
        let arc = ArcTrack {
            id: Uuid::from_u128(11),
            layer: front,
            width_nm: 200_000,
            center: p(8_000_000, 14_000_000),
            start: p(8_000_000, 12_000_000),
            end: p(10_000_000, 14_000_000),
            direction: Direction::Clockwise,
        };
        s.apply(SET_ARCS, &json!({"arcs":[arc],"board":target.board,"expected_revision":s.revision()})).unwrap();
        target
    };

    let mut silk = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut silk, LayerPurpose::Silkscreen);
    let silk_target = add_foreign_arc(&mut silk);
    let saved = encode_documents(silk.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&saved[&test_board_path(&saved)]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/85");
    let native = compute(view(&silk)).unwrap();
    let area_has = |at| native.zones[0].islands.iter().any(|island| island.region.contains(at).unwrap() == Some(true));
    assert!(!area_has([8_000_000, 12_000_000]));
    assert!(!area_has([8_000_000, 11_800_000]));
    assert!(area_has([8_000_000, 11_600_000]));
    let mut job = silk.prepare_zone_fill(silk_target, true).unwrap();
    let request = job.worker_request().unwrap();
    let accepted = job.accept_worker_response(&super::worker::execute(&request)).unwrap().unwrap();
    assert_eq!(accepted.copper, native.copper);
    assert_eq!(accepted.zones[0].islands[0].contacts, native.zones[0].islands[0].contacts);
    let ready = silk.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");

    let mut outline = fixture(Connection::Solid, 0);
    add_closed_curved_drawing(&mut outline, LayerPurpose::Outline);
    let outline_target = add_foreign_arc(&mut outline);
    let native = compute(view(&outline)).unwrap();
    assert!(!native.zones[0].islands.is_empty());
    let mut job = outline.prepare_zone_fill(outline_target, true).unwrap();
    let request = job.worker_request().unwrap();
    let accepted = job.accept_worker_response(&super::worker::execute(&request)).unwrap().unwrap();
    assert_eq!(accepted.copper, native.copper);
    assert_eq!(island_bytes(&accepted), island_bytes(&native));
    let ready = outline.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(ready["zone_fill"]["result"]["state"], "ready");
}

/// A square of side `side` nm with its lower-left corner at (`x`, `y`).
fn square(x: i64, y: i64, side: i64) -> Regions {
    rectangle(x, y, side, side)
}

/// An axis-aligned rectangle with its lower-left corner at (`x`, `y`).
fn rectangle(x: i64, y: i64, width: i64, height: i64) -> Regions {
    Regions::polygon(&[[x, y], [x + width, y], [x + width, y + height], [x, y + height]]).unwrap()
}

/// Two 2 mm squares joined by a 1 mm long bridge of the given width, centred on y = 1 mm.
fn dumbbell(bridge_nm: i64) -> Regions {
    let pair = square(0, 0, 2_000_000).boolean(&square(3_000_000, 0, 2_000_000), Operation::Union).unwrap();
    pair.boolean(&rectangle(1_000_000, 1_000_000 - bridge_nm / 2, 3_000_000, bridge_nm), Operation::Union).unwrap()
}

/// A neck narrower than the minimum width is cut, splitting the island in two; each half keeps
/// its interior and loses its convex corners and the neck.
#[test]
fn minimum_width_cuts_a_neck_narrower_than_the_width() {
    let (islands, removed) = open_to_width(&dumbbell(50_000), 100_000, None).unwrap();
    assert!(removed.is_empty());
    assert_eq!(islands.len(), 2);
    for island in &islands {
        assert_eq!(island.contains([2_500_000, 1_000_000]).unwrap(), Some(false));
        // Each square loses its four convex corners, r²(1 − π/4) each with r = 50 µm. Where the
        // neck met the square, a disc of radius r still fits and leaves a cap at most
        // r − √(r² − (w_neck/2)²) ≈ 6.7 µm long; nothing else of the neck remains.
        let area = island.area().unwrap().value_nm2;
        let corners = 4. * 50_000f64.powi(2) * (1. - std::f64::consts::FRAC_PI_4);
        assert!(area > 4e12 - corners && area < 4e12 - corners + 6_700. * 50_000., "{area}");
        let [x0, _, x1, _] = island.bounds_nm().unwrap();
        assert!(x1 - x0 < 2_007_000., "{x0}..{x1}");
    }
    assert!(islands.iter().any(|island| island.contains([1_000_000, 1_000_000]).unwrap() == Some(true)));
    assert!(islands.iter().any(|island| island.contains([4_000_000, 1_000_000]).unwrap() == Some(true)));
}

/// A neck at least as wide as the minimum width stays, and the island stays whole.
#[test]
fn minimum_width_keeps_a_neck_wider_than_the_width() {
    let (islands, removed) = open_to_width(&dumbbell(150_000), 100_000, None).unwrap();
    assert!(removed.is_empty());
    let [island] = islands.as_slice() else { panic!("{} islands", islands.len()) };
    assert_eq!(island.contains([2_500_000, 1_000_000]).unwrap(), Some(true));
    assert_eq!(island.contains([2_500_000, 1_070_000]).unwrap(), Some(true));
}

/// Copper exactly as wide as the minimum width survives the opening, as a thermal spoke as
/// wide as the setting must, for even and odd widths, without a kernel refusal; copper 10 µm
/// narrower, well beyond the retry tolerance, is still cut.
#[test]
fn minimum_width_keeps_a_neck_exactly_as_wide_as_the_width() {
    for width in [100_000, 100_001] {
        let (islands, removed) = open_to_width(&dumbbell(width), width, None).unwrap();
        assert!(removed.is_empty(), "{width}: {removed:?}");
        let [island] = islands.as_slice() else { panic!("{width}: {} islands", islands.len()) };
        assert_eq!(island.contains([2_500_000, 1_000_000]).unwrap(), Some(true), "{width}");
        let (islands, removed) = open_to_width(&dumbbell(width - 10_000), width, None).unwrap();
        assert!(removed.is_empty(), "{width}: {removed:?}");
        assert_eq!(islands.len(), 2, "{width}");
    }
    // A standalone strip exactly as wide as the width stays at an even and an odd width; one
    // 2 nm narrower is removed.
    for width in [100_000, 100_001] {
        let (islands, removed) = open_to_width(&rectangle(0, 0, 3_000_000, width), width, None).unwrap();
        assert!(removed.is_empty(), "{width}: {removed:?}");
        assert_eq!(islands.len(), 1, "{width}");
        let (islands, removed) = open_to_width(&rectangle(0, 0, 3_000_000, width - 2), width, None).unwrap();
        assert!(islands.is_empty(), "{width}: a strip 2 nm narrower is removed");
        assert_eq!(removed.len(), 1, "{width}");
    }
}

/// An island with no part as wide as the minimum width is removed and reported with its
/// original area and bounds; the wide island beside it stays.
#[test]
fn minimum_width_drops_an_island_that_vanishes() {
    let strip = rectangle(3_000_000, 0, 3_000_000, 50_000);
    let material = square(0, 0, 2_000_000).boolean(&strip, Operation::Union).unwrap();
    let (islands, removed) = open_to_width(&material, 100_000, None).unwrap();
    assert_eq!(islands.len(), 1);
    assert_eq!(islands[0].contains([1_000_000, 1_000_000]).unwrap(), Some(true));
    let [gone] = removed.as_slice() else { panic!("{removed:?}") };
    assert_eq!(gone.reason, RemovalReason::MinimumWidth);
    assert!((gone.area_nm2 - 1.5e11).abs() < 1.0, "{gone:?}");
    assert_eq!(gone.bounds_nm, [3_000_000., 0., 6_000_000., 50_000.]);
}

/// A pour with more edges than one kernel operation holds still gets its minimum width: the
/// 50 µm strip between each pair of holes goes, and nothing else changes (#855).
#[test]
fn minimum_width_handles_more_edges_than_one_operation_holds() {
    // 1200 holes of 8 edges: one kernel operation takes 1024 loops and 8192 edges.
    const PITCH: i64 = 1_000_000;
    let [columns, rows] = [40, 30];
    let pair = |index: i64| {
        let (x, y) = ((index % columns + 1) * PITCH, (index / columns + 1) * PITCH);
        square(x, y, 300_000).boolean(&square(x + 350_000, y, 300_000), Operation::Union).unwrap()
    };
    let pairs: Vec<_> = (0..columns * rows).map(pair).collect();
    let sheet = rectangle(0, 0, (columns + 2) * PITCH, (rows + 2) * PITCH);
    let material = sheet.subtract_independent_enclosed(&pairs).unwrap().unwrap();
    let (islands, removed) = open_to_width(&material, 100_000, None).unwrap();
    assert!(removed.is_empty());
    let [island] = islands.as_slice() else { panic!("{} islands", islands.len()) };
    let lost = (material.area().unwrap().value_nm2 - island.area().unwrap().value_nm2) / pairs.len() as f64;
    // A disc still reaches a little way into both ends of a strip.
    assert!(lost > 50_000. * 280_000. && lost < 50_000. * 300_000. + 1e7, "{lost}");
    assert_eq!(island.contains([PITCH + 325_000, PITCH + 150_000]).unwrap(), Some(false));
    assert_eq!(island.contains([PITCH + 325_000, PITCH + 400_000]).unwrap(), Some(true));
}

/// Opening an island in parts gives what opening it whole gives, with copper caught between
/// holes kept as an island of its own.
#[test]
fn minimum_width_gives_the_same_in_parts_as_whole() {
    let cuts = [
        // A ring of four walls around a 1 mm island, with 40 µm of copper at each corner.
        rectangle(2_000_000, 2_000_000, 1_400_000, 200_000),
        rectangle(2_000_000, 3_240_000, 1_400_000, 200_000),
        rectangle(2_000_000, 2_240_000, 200_000, 960_000),
        rectangle(3_200_000, 2_240_000, 200_000, 960_000),
        // One hole near the edge and one far from everything.
        Regions::circle([5_000_000, 350_000], 600_000).unwrap(),
        Regions::circle([6_000_000, 5_000_000], 600_000).unwrap(),
    ];
    let material = cuts.iter().fold(square(0, 0, 8_000_000), |sheet, cut| clip(&sheet, cut, Operation::Difference).unwrap());
    let radius = 49_999;
    let Ok(whole) = open_island(&material, radius, None) else { panic!("the whole island opens") };
    let parts = open_in_parts(&material, radius, None).unwrap().expect("the island has separate parts");
    assert_eq!((whole.region_count(), parts.region_count()), (2, 2));
    for operation in [(&whole, &parts), (&parts, &whole)] {
        let rest = clip(operation.0, operation.1, Operation::Difference).unwrap();
        assert!(rest.area().unwrap().value_nm2 < 100., "{:?}", rest.area());
    }
}

/// A width of 0 returns the islands exactly as filled, so the default changes no fill.
#[test]
fn minimum_width_of_zero_changes_nothing() {
    let material = dumbbell(50_000).boolean(&rectangle(3_000_000, 3_000_000, 3_000_000, 50_000), Operation::Union).unwrap();
    let (islands, removed) = open_to_width(&material, 0, None).unwrap();
    assert!(removed.is_empty());
    assert_eq!(islands, material.islands().collect::<Vec<_>>());
}

/// A thermal zone whose minimum width exceeds its spoke width draws its spokes at the minimum
/// width, so its pads stay connected (#1602); the setting is still accepted, and fill
/// inspection warns with a stable reason code. Spokes as wide as the width give no warning.
#[test]
fn minimum_width_above_the_spoke_width_draws_spokes_at_the_minimum_width_and_warns() {
    use crate::board::zones::{SET_ZONE, SettingWarning};
    let narrow = Options { min_width_nm: 400_000, spoke_width_nm: 300_000, ..Options::default() };
    assert_eq!(narrow.warnings(), [SettingWarning::MinWidthExceedsSpokeWidth]);
    assert!(Options { min_width_nm: 300_000, ..narrow.clone() }.warnings().is_empty());
    assert!(Options { connection: Connection::Solid, ..narrow.clone() }.warnings().is_empty());
    assert!(Options::default().warnings().is_empty());

    let mut s = fixture(Connection::Thermal, 0);
    let target = view(&s).target;
    let plain = s.execute(super::REFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert!(plain["zone_fill"]["result"]["zones"][0].get("warnings").is_none(), "{plain}");
    let zone = view(&s).zones()[0].clone();
    s.apply(SET_ZONE, &json!({"zone":zone.id,"options":narrow,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let filled = compute(v).unwrap();
    assert!(v.ratsnest_with_copper(&filled.copper).unwrap().lines.len() < v.ratsnest().unwrap().lines.len(), "the widened spokes join the pads");
    let report = s.execute(super::REFILL_ZONES, &json!({"board":target.board})).unwrap();
    let warning = &report["zone_fill"]["result"]["zones"][0]["warnings"][0];
    assert_eq!(warning["reason"], "min_width_exceeds_spoke_width");
    assert_eq!(warning["message"], SettingWarning::MinWidthExceedsSpokeWidth.message());
}

/// A pad whose spoke-width override is narrower than the zone's minimum copper width keeps its
/// thermal connection (#1602): its spokes are drawn at the minimum width, which the trim keeps.
/// Without a minimum width the same override draws spokes too narrow to span 0.24 mm.
#[test]
fn a_spoke_override_below_the_minimum_width_is_drawn_at_the_minimum_width() {
    use super::super::definition::USER_ARTWORK_FORMAT;
    use crate::board::zones::SET_ZONE;
    // Fill with every pad overriding its spoke width, then report the resolved spoke
    // width, whether the pour joins any pads, and how many of the probed pad's spokes span 0.12
    // and 0.24 mm midway across the thermal gap.
    let fill = |override_nm: i64, min_width_nm: i64| {
        let mut s = fixture(Connection::Thermal, 0);
        let zone = view(&s).zones()[0].clone();
        let options = Options { min_width_nm, ..zone.options.clone() };
        s.apply(SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":s.revision()})).unwrap();
        let mut snapshot = s.snapshot().unwrap().as_ref().clone();
        let board = Arc::make_mut(&mut snapshot.board);
        for definition in board.definitions.values_mut() {
            let definition = Arc::make_mut(definition);
            definition.format = USER_ARTWORK_FORMAT.into();
            definition.process = Some(Process { thermal_spoke_width_nm: Some(override_nm), ..Process::default() });
        }
        let v = snapshot.boards().next().unwrap();
        let zone = &v.zones()[0];
        let pad = obstacles(v, &BoardGeometry::new(v))
            .unwrap()
            .into_iter()
            .find(|o| o.pad && o.net == Some(zone.net) && o.object.layers.contains(&zone.layers[0]))
            .unwrap();
        let (_, gap, spoke) = pad.process.resolve(&zone.options, pad.through_hole);
        let filled = compute(v).unwrap();
        let joined = v.ratsnest_with_copper(&filled.copper).unwrap().lines.len() < v.ratsnest().unwrap().lines.len();
        let [x0, y0, x1, y1] = pad.object.contour.bounds();
        let (cx, cy, mid) = ((x0 + x1) / 2., (y0 + y1) / 2., gap as f64 / 2.);
        let covered = |x: f64, y: f64| {
            filled.zones[0].islands.iter().any(|island| island.region.contains([x.round() as i64, y.round() as i64]).unwrap() == Some(true))
        };
        let spanning = |half: f64| {
            [
                covered(x1 + mid, cy - half) && covered(x1 + mid, cy + half),
                covered(x0 - mid, cy - half) && covered(x0 - mid, cy + half),
                covered(cx - half, y1 + mid) && covered(cx + half, y1 + mid),
                covered(cx - half, y0 - mid) && covered(cx + half, y0 - mid),
            ]
            .into_iter()
            .filter(|spans| *spans)
            .count()
        };
        (spoke, joined, spanning(60_000.), spanning(120_000.))
    };
    let (spoke, joined, narrow, wide) = fill(150_000, 0);
    assert_eq!(spoke, 150_000);
    assert!(joined && narrow > 0, "the 0.15 mm spokes join the pad");
    assert_eq!(wide, 0, "a 0.15 mm spoke does not span 0.24 mm");
    let (spoke, joined, narrow, wide) = fill(150_000, 250_000);
    assert_eq!(spoke, 250_000, "the override is raised to the minimum width");
    assert!(joined, "the minimum-width trim keeps the widened spokes");
    assert!(wide > 0 && wide == narrow, "every retained spoke is at least 0.24 mm wide: {wide} of {narrow}");
    // A new zone's default minimum width over a 0.1 mm override.
    let (spoke, joined, narrow, _) = fill(100_000, crate::board::zones::Options::new_zone().min_width_nm);
    assert_eq!(spoke, crate::board::zones::DEFAULT_MIN_WIDTH_NM);
    assert!(joined && narrow > 0, "a new zone keeps the pad connected with 0.15 mm spokes");
}

/// A minimum width is stored only when set, in board format 69; a board without one keeps
/// format 59 and its bytes. Older headers, a stored 0 and an unused format 69 are refused,
/// and the command refuses a width outside the shared dimension bounds.
#[test]
fn minimum_width_storage_round_trips_and_is_refused_in_other_formats() {
    use crate::persistence::{decode_documents, encode_documents};
    let mut s = two_islands(false);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    let plain_board: serde_json::Value = serde_json::from_slice(&plain[&path]).unwrap();
    assert_eq!(plain_board["format"], "pcbcraft-board/59");
    assert!(plain_board["zones"][0]["options"].get("min_width_nm").is_none());

    let zone = view(&s).zones()[0].clone();
    for refused in [1, 9_999, 10_000_001, -10_000] {
        let options = Options { min_width_nm: refused, ..zone.options.clone() };
        assert!(s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":s.revision()})).is_err());
    }
    let options = Options { min_width_nm: 150_000, ..zone.options.clone() };
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":s.revision()})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board: serde_json::Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/69");
    assert_eq!(board["zones"][0]["options"]["min_width_nm"], 150_000);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let with = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut changed = board.clone();
        edit(&mut changed);
        let mut documents = saved.clone();
        documents.insert(path.clone(), serde_json::to_vec(&changed).unwrap());
        decode_documents(&documents)
    };
    assert!(with(&|b| b["format"] = json!("pcbcraft-board/59")).unwrap_err().contains("minimum width requires board format 69"));
    assert!(with(&|b| b["zones"][0]["options"]["min_width_nm"] = json!(0)).unwrap_err().contains("omitted when 0"));
    let unused = with(&|b| {
        b["zones"][0]["options"].as_object_mut().unwrap().remove("min_width_nm");
    });
    assert!(unused.unwrap_err().contains("format 69 requires a zone minimum width"));

    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"options":zone.options,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
}
/// A zone on both copper layers fills each layer from its one outline (#1062): one entry per
/// layer with the zone's UUID and net, foreign clearance kept on each layer, and the worker
/// transport accepting both entries but refusing a reply that omits one. DRC finds no
/// unavailable fill.
#[test]
fn multi_layer_zone_fills_each_copper_layer_independently() {
    let mut s = fixture(Connection::Solid, 0);
    let mut layers = copper_layers(&s);
    layers.sort();
    let zone = view(&s).zones()[0].clone();
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone.id,"layers":layers,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let result = compute(v).unwrap();
    assert!(result.problems.is_empty(), "{:?}", result.problems);
    let mut filled: Vec<_> = result.zones.iter().map(|entry| (entry.id, entry.net, entry.layer)).collect();
    filled.sort();
    assert_eq!(filled, layers.iter().map(|layer| (zone.id, zone.net, *layer)).collect::<Vec<_>>());
    let geometry = BoardGeometry::new(v);
    let objects = obstacles(v, &geometry).unwrap();
    for entry in &result.zones {
        assert!(!entry.islands.is_empty(), "layer {}", entry.layer);
        for island in &entry.islands {
            for other in objects.iter().filter(|o| o.net != Some(entry.net) && o.object.layers.contains(&entry.layer)) {
                let grown = region(&other.object.contour, v.effective_rules().values.clearance_nm).unwrap();
                assert!(
                    clip(&island.region, &grown, Operation::Intersection).unwrap().is_empty(),
                    "clearance to {} on {}",
                    other.object.name,
                    entry.layer
                );
            }
        }
    }
    let report = v.check_design(v.effective_rules().values);
    assert_eq!(report.counts.get(&super::super::drc::Kind::ZoneFillUnavailable).copied().unwrap_or(0), 0, "{report:#?}");

    let mut job = s.prepare_zone_fill(v.target, true).unwrap();
    let request = job.worker_request().unwrap();
    let response = super::worker::execute(&request);
    let transported = job.accept_worker_response(&response).unwrap().unwrap();
    assert_eq!(transported.zones.len(), 2);
    // A response missing one layer's entry is refused rather than read as an empty layer.
    let mut short: serde_json::Value = serde_json::from_str(&response).unwrap();
    short["result"]["Ok"]["zones"].as_array_mut().unwrap().pop();
    let mut job = s.prepare_zone_fill(v.target, true).unwrap();
    let _ = job.worker_request().unwrap();
    assert!(job.accept_worker_response(&short.to_string()).is_err());
}

/// A minimum width on a zone filled on both copper layers trims each layer's fill (#855). The
/// zone outline is two 5 mm squares joined by a 50 µm neck, clear of the fixture's copper:
/// without a width every layer fills it as one island through the neck; at 100 µm every layer
/// loses the neck and keeps both squares as separate islands.
#[test]
fn minimum_width_trims_each_layer_of_a_multi_layer_zone() {
    let mut s = two_islands(false);
    let mut layers = copper_layers(&s);
    layers.sort();
    let zone = view(&s).zones()[0].clone();
    let (neck_y, half_neck) = (5_000_000, 25_000);
    let points = [
        [40_000_000, 0],
        [45_000_000, 0],
        [45_000_000, neck_y - half_neck],
        [50_000_000, neck_y - half_neck],
        [50_000_000, 0],
        [55_000_000, 0],
        [55_000_000, 10_000_000],
        [50_000_000, 10_000_000],
        [50_000_000, neck_y + half_neck],
        [45_000_000, neck_y + half_neck],
        [45_000_000, 10_000_000],
        [40_000_000, 10_000_000],
    ]
    .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let fill = |s: &mut Session, min_width_nm: i64| {
        let options = Options { min_width_nm, ..zone.options.clone() };
        s.apply(
            super::super::zones::SET_ZONE,
            &json!({"zone":zone.id,"layers":layers,"points":points,"options":options,"expected_revision":s.revision()}),
        )
        .unwrap();
        let result = compute(view(s)).unwrap();
        let mut filled: Vec<_> = result.zones.iter().map(|entry| entry.layer).collect();
        filled.sort();
        assert_eq!(filled, layers, "one fill per selected layer at width {min_width_nm}");
        result
    };
    let covers = |entry: &ZoneFill, point: [i64; 2]| entry.islands.iter().any(|island| island.region.contains(point).unwrap() == Some(true));
    let (neck, left, right) = ([47_500_000, neck_y], [42_500_000, neck_y], [52_500_000, neck_y]);
    let plain = fill(&mut s, 0);
    for entry in &plain.zones {
        assert_eq!(entry.islands.len(), 1, "layer {}", entry.layer);
        assert!(covers(entry, neck), "layer {}", entry.layer);
    }
    let trimmed = fill(&mut s, 100_000);
    for entry in &trimmed.zones {
        assert_eq!(entry.islands.len(), 2, "layer {}", entry.layer);
        assert!(!covers(entry, neck), "layer {} keeps the neck", entry.layer);
        assert!(covers(entry, left) && covers(entry, right), "layer {}", entry.layer);
        assert!(entry.removed.is_empty(), "layer {}: {:?}", entry.layer, entry.removed);
    }
}

/// Two round clearances whose gap is a little under the minimum width. Opening alone leaves a
/// neck much thinner than the gap, ends that touch or ends a few nanometres apart, depending on
/// the spacing. Every spacing must give copper that is wide enough or apart, and that exports.
#[test]
fn opening_between_round_clearances_leaves_no_thin_neck() {
    let radius = 49_999_f64;
    let clearance = 500_000_f64;
    // At this centre spacing the two round ends just touch.
    let touching = (2. * (clearance * clearance + 2. * clearance * radius).sqrt()).round() as i64;
    for offset in [-5_000, -2_000, -1_000, -500, -100, -10, -1, 0, 1, 10, 100, 500, 1_000, 2_000, 3_000] {
        let spacing = touching + offset;
        for centers in [[[0, -spacing / 2], [0, spacing - spacing / 2]], [[-spacing / 2, 0], [spacing - spacing / 2, 0]]] {
            let circles = centers.map(|center| Regions::circle(center, 2 * clearance as i64).unwrap());
            let plane = rectangle(-2_000_000, -2_000_000, 4_000_000, 4_000_000);
            let material = plane.subtract_independent_enclosed(&circles).unwrap().unwrap();
            let (islands, removed) = open_to_width(&material, 100_000, None).unwrap();
            assert!(removed.is_empty());
            assert_eq!(islands.len(), 1, "the copper still joins around both circles at {offset}");
            for island in &islands {
                let checked = super::super::fabrication::check_pour_island(island, crate::board::origin::Frame::BOARD_ZERO);
                assert!(checked.is_ok(), "offset {offset}: {:?}", checked.err());
            }
            // Opening alone leaves less than 0.09 mm of copper here at every one of these spacings.
            assert_eq!(islands[0].contains([0, 0]).unwrap(), Some(false), "offset {offset}");
        }
    }
    // Exactly as wide as the setting: the neck stays.
    let circles = [-550_000, 550_000].map(|y| Regions::circle([0, y], 1_000_000).unwrap());
    let plane = rectangle(-2_000_000, -2_000_000, 4_000_000, 4_000_000);
    let material = plane.subtract_independent_enclosed(&circles).unwrap().unwrap();
    let (islands, _) = open_to_width(&material, 100_000, None).unwrap();
    assert_eq!(islands[0].contains([0, 0]).unwrap(), Some(true));
}

/// Sharp corners of two cutouts close together leave a neck that any disc could rest across.
/// A disc that only bulges between two corners, without copper beyond them, is no neck.
#[test]
fn opening_cuts_a_neck_between_sharp_corners_but_not_a_bulge() {
    let plane = rectangle(0, 0, 4_000_000, 4_000_000);
    let cutouts = [rectangle(1_000_000, 1_000_000, 1_000_000, 1_000_000), rectangle(2_030_000, 2_030_000, 1_000_000, 1_000_000)];
    let material = plane.subtract_independent_enclosed(&cutouts).unwrap().unwrap();
    let (islands, _) = open_to_width(&material, 100_000, None).unwrap();
    assert_eq!(islands.len(), 1);
    assert_eq!(islands[0].contains([2_015_000, 2_015_000]).unwrap(), Some(false));

    // A 0.05 mm inlet into one wall: the disc at its mouth bulges in slightly and stays.
    let inlet = Regions::polygon(&[
        [0, 0],
        [4_000_000, 0],
        [4_000_000, 2_000_000],
        [2_050_000, 2_000_000],
        [2_050_000, 3_000_000],
        [2_000_000, 3_000_000],
        [2_000_000, 2_000_000],
        [0, 2_000_000],
    ])
    .unwrap();
    let (islands, _) = open_to_width(&inlet, 100_000, None).unwrap();
    assert_eq!(islands.len(), 1);
    assert_eq!(islands[0].contains([2_025_000, 1_980_000]).unwrap(), Some(true));
}

/// Copper a little narrower than 0.15 mm runs up between a wall and the corner of a cutout, with
/// wide copper below the corner. Opening alone leaves two round ends that meet in a cusp a few
/// micrometres from the corner, with an edge of about 2 µm or two edges 0.2–0.6 µm apart that
/// fabrication export refuses (#855). The copper they bit out of the corner must come back.
/// These are the board coordinates of a zone with these two holes that the design check refused.
#[test]
fn opening_beside_a_cutout_corner_keeps_the_corner() {
    let (x0, y0) = (-19_800_000, -3_800_000);
    for (width, probe) in [(148_360, true), (148_500, true), (149_000, false)] {
        let wall = rectangle(x0 + 500_000, y0 + 500_000, 500_000, 2_000_000);
        // The cutout's corner, and its left side rising from it at 84°.
        let corner = [x0 + 1_000_000 + width, y0 + 1_500_000];
        let top = [corner[0] + 104_528, y0 + 2_494_522];
        let cutout = Regions::polygon(&[corner, [x0 + 1_800_000, corner[1]], [x0 + 1_800_000, top[1]], top]).unwrap();
        let material = rectangle(x0, y0, 3_000_000, 3_000_000).subtract_independent_enclosed(&[wall, cutout]).unwrap().unwrap();
        let (islands, removed) = open_to_width(&material, 150_000, None).unwrap();
        assert!(removed.is_empty(), "{width}");
        assert_eq!(islands.len(), 1, "{width}");
        let checked = super::super::fabrication::check_pour_island(&islands[0], crate::board::origin::Frame::BOARD_ZERO);
        assert!(checked.is_ok(), "{width}: {:?}", checked.err());
        if probe {
            // 1.5 µm above the corner, beside the cutout and outside both round ends: copper only
            // once the bite is put back. At 0.149 mm the round end above reaches this point.
            assert_eq!(islands[0].contains([corner[0] - 80, corner[1] + 1_500]).unwrap(), Some(true), "{width}");
        }
    }
}

/// The gap between a round clearance and the outline is exactly twice the opening radius, so the
/// shrunken hole just touches the shrunken outline. The hole must come back at its own size.
#[test]
fn opening_keeps_the_size_of_a_clearance_that_just_fits_beside_an_edge() {
    for gap in [99_997, 99_998, 99_999, 100_000] {
        let plane = rectangle(0, 0, 4_000_000, 2_000_000);
        let hole = Regions::circle([2_000_000, 2_000_000 - gap - 400_002], 2 * 400_002).unwrap();
        let material = plane.subtract_independent_enclosed(&[hole]).unwrap().unwrap();
        let (islands, _) = open_to_width(&material, 100_000, None).unwrap();
        assert_eq!(islands.len(), 1, "gap {gap}");
        // Beside and below the hole, where the copper is wide.
        for point in [[2_430_000, 1_500_000], [1_570_000, 1_500_000], [2_000_000, 1_070_000]] {
            assert_eq!(islands[0].contains(point).unwrap(), Some(true), "gap {gap} at {point:?}");
        }
        // The middle of the hole, and 0.01 mm inside its top.
        for y in [1_500_000, 2_000_000 - gap - 10_000] {
            assert_eq!(islands[0].contains([2_000_000, y]).unwrap(), Some(false), "gap {gap}, hole at {y}");
        }
        // The strip above the hole is exactly as wide as the setting here: it stays, right down to the hole.
        if gap == 100_000 {
            for y in [1_910_000, 1_950_000] {
                assert_eq!(islands[0].contains([2_000_000, y]).unwrap(), Some(true), "strip at {y}");
            }
        }
    }
}

/// Track segments that block the north and south spokes of the first same-net pad.
fn thermal_spoke_blocks(s: &Session) -> (String, Point, [[Point; 2]; 2]) {
    let (pad, [x0, y0, x1, y1]) = {
        let v = view(s);
        let geometry = BoardGeometry::new(v);
        let pad = obstacles(v, &geometry).unwrap().into_iter().find(|o| o.pad && o.net == Some(v.zones()[0].net)).unwrap();
        (pad.object.name.clone(), pad.object.contour.bounds())
    };
    let (cx, cy) = (((x0 + x1) / 2.) as i64, ((y0 + y1) / 2.) as i64);
    // A 0.5 mm track 0.25 mm beyond the pad edge, so its 0.2 mm clearance covers the
    // spoke's whole length outside the gap while the track itself stays clear of the pad.
    let reach = ((y1 - y0) / 2.) as i64 + 500_000;
    let blocks = [cy + reach, cy - reach].map(|y_nm| [cx - 500_000, cx + 500_000].map(|x_nm| Point { x_nm, y_nm }));
    (pad, Point { x_nm: cx, y_nm: cy }, blocks)
}

/// Add a clearance obstacle on the thermal zone's layer through the production edit.
fn block_thermal_spoke(s: &mut Session, points: [Point; 2]) {
    let layer = copper_layers(s)[0];
    s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"width_nm":500_000,"points":points,"expected_revision":s.revision()})).unwrap();
}

/// A real one-spoke violation for the report schema inventory.
pub(in crate::board) fn one_spoke_board() -> Session {
    let mut s = fixture(Connection::Thermal, 0);
    let (_, _, blocks) = thermal_spoke_blocks(&s);
    for block in blocks {
        block_thermal_spoke(&mut s, block);
    }
    s
}

/// Other-net copper hems in one same-net pad until only one spoke reaches the fill. The
/// pad's copper still joins the zone, and the design check names it with both counts.
#[test]
fn a_pad_reached_by_one_spoke_is_reported_with_found_and_required_counts() {
    use super::super::drc::Kind;
    let mut s = fixture(Connection::Thermal, 0);
    let (pad, at, [north, south]) = thermal_spoke_blocks(&s);
    let thermal = |s: &Session| {
        let v = view(s);
        let report = v.check_design(v.effective_rules().values);
        let found: Vec<_> = report.violations.into_iter().filter(|violation| violation.kind == Kind::ThermalSpokes).collect();
        assert_eq!(report.counts.get(&Kind::ThermalSpokes).copied().unwrap_or(0), found.len());
        let airwires = v.ratsnest_with_copper(&compute(v).unwrap().copper).unwrap().lines.len();
        (found, airwires)
    };

    // The neighboring pad of the same part already blocks one spoke. Three remain, then
    // two once the first track is added: both meet the minimum.
    assert!(thermal(&s).0.is_empty());
    block_thermal_spoke(&mut s, north);
    let (found, airwires) = thermal(&s);
    assert!(found.is_empty(), "{found:?}");

    block_thermal_spoke(&mut s, south);
    let (found, hemmed_airwires) = thermal(&s);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(&found[0].items[1..], std::slice::from_ref(&pad));
    assert_eq!(found[0].message, format!("Pad {pad} reaches the zone with 1 of 2 required thermal spokes."));
    assert_eq!(found[0].at, at);
    assert_eq!(hemmed_airwires, airwires, "the single spoke still joins the pad");
}

/// The minimum-width trim can turn the spoke toward the part's other pad into a dead end. It
/// must not stand in for a real spoke: the design check still names one of two (#2098).
#[test]
fn a_spoke_that_the_trim_leaves_dead_is_neither_filled_nor_counted() {
    use super::super::drc::Kind;
    let mut s = fixture(Connection::Thermal, 0);
    let (pad, at, blocks) = thermal_spoke_blocks(&s);
    for block in blocks {
        block_thermal_spoke(&mut s, block);
    }
    let (zone, options, probe) = {
        let v = view(&s);
        let geometry = BoardGeometry::new(v);
        let objects = obstacles(v, &geometry).unwrap();
        let own = objects.iter().find(|o| o.object.name == pad).unwrap().object.contour.bounds();
        // The other pad of the part, beside this one, on another net.
        let gap_to = |b: [f64; 4]| (b[0] - own[2]).max(own[0] - b[2]);
        let level = |b: [f64; 4]| b[1] < at.y_nm as f64 && b[3] > at.y_nm as f64;
        let bounds = objects.iter().filter(|o| o.pad && o.object.name != pad).map(|o| o.object.contour.bounds());
        let other = bounds.filter(|b| level(*b)).min_by(|a, b| gap_to(*a).total_cmp(&gap_to(*b))).unwrap();
        let clearance = v.effective_rules().values.clearance_nm;
        // 0.1 mm of copper is left between the thermal gap and the other pad's clearance.
        let thermal_gap_nm = gap_to(other) as i64 - clearance - 100_000;
        assert!(thermal_gap_nm > 0, "the pads are {} apart", gap_to(other));
        let options = Options { thermal_gap_nm, spoke_width_nm: 300_000, min_width_nm: 250_000, ..v.zones()[0].options.clone() };
        let east = other[0] > own[2];
        let x_nm = if east { own[2] as i64 + thermal_gap_nm / 2 } else { own[0] as i64 - thermal_gap_nm / 2 };
        (v.zones()[0].id, options, [x_nm, at.y_nm])
    };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let fill = compute(v).unwrap();
    assert!(fill.zones[0].islands.iter().all(|island| island.region.contains(probe).unwrap() != Some(true)), "no stub at {probe:?}");
    let report = v.check_design(v.effective_rules().values);
    let found: Vec<_> =
        report.violations.iter().filter(|violation| violation.kind == Kind::ThermalSpokes && violation.items.contains(&pad)).collect();
    assert_eq!(found.len(), 1, "{:?}", report.counts);
    assert_eq!(found[0].message, format!("Pad {pad} reaches the zone with 1 of 2 required thermal spokes."));
}

/// With a minimum width, every thermal pad is recounted against the trimmed copper. A spoke
/// exactly as wide as the minimum survives the trim, so the pad keeps its one spoke and the
/// finding still names one of two, with the pad still joined.
#[test]
fn a_spoke_as_wide_as_the_minimum_width_still_counts_after_the_trim() {
    use super::super::drc::Kind;
    let mut s = fixture(Connection::Thermal, 0);
    let (pad, _, [north, south]) = thermal_spoke_blocks(&s);
    block_thermal_spoke(&mut s, north);
    block_thermal_spoke(&mut s, south);
    let v = view(&s);
    let airwires = v.ratsnest_with_copper(&compute(v).unwrap().copper).unwrap().lines.len();
    let zone = v.zones()[0].id;
    let options = Options { min_width_nm: v.zones()[0].options.spoke_width_nm, ..v.zones()[0].options };
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let report = v.check_design(v.effective_rules().values);
    let found: Vec<_> = report.violations.into_iter().filter(|violation| violation.kind == Kind::ThermalSpokes).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].message, format!("Pad {pad} reaches the zone with 1 of 2 required thermal spokes."));
    assert_eq!(v.ratsnest_with_copper(&compute(v).unwrap().copper).unwrap().lines.len(), airwires, "the spoke still joins the pad");
}

#[test]
fn a_pad_is_not_credited_when_its_only_spoke_lands_on_a_removed_island() {
    use super::super::drc::Kind;
    let mut s = fixture(Connection::Thermal, 0);
    let (pad, _, blocks) = thermal_spoke_blocks(&s);
    for points in blocks {
        block_thermal_spoke(&mut s, points);
    }
    let v = view(&s);
    let report = v.check_design(v.effective_rules().values);
    assert!(report.violations.iter().any(|v| v.kind == Kind::ThermalSpokes && v.items.contains(&pad)));

    // This minimum exceeds the fixture's entire outline area. Its one usable spoke
    // used to get credit even though all zone copper, including its island, was removed.
    let zone = v.zones()[0].id;
    let options = Options { min_island_area_nm2: 5_000_000_000_000_000, ..v.zones()[0].options };
    s.apply(super::super::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()})).unwrap();
    let v = view(&s);
    let fill = compute(v).unwrap();
    assert!(fill.zones[0].islands.is_empty() && fill.zones[0].dropped > 0);
    assert_eq!(v.ratsnest_with_copper(&fill.copper).unwrap().lines.len(), v.ratsnest().unwrap().lines.len());
    let report = v.check_design(v.effective_rules().values);
    assert!(report.violations.iter().any(|v| v.kind == Kind::ZoneDisconnected && v.items.contains(&pad)));
    assert_eq!(report.counts.get(&Kind::ThermalSpokes).copied().unwrap_or(0), 0);
}

/// The issue's via position (#1177): a 0.6 mm via at (101.7, 97.8) mm whose clearance
/// offset reaches y = 98.3 mm, 0.3 + 0.2 mm above its center.
const TANGENT_VIA_NM: [i64; 2] = [101_700_000, 97_800_000];

/// A 0.6 mm via of another net placed below a foreign pad of the fixture so that the via's
/// clearance offset overlaps the pad's by `overlap_nm`: 0 is exact tangency, negative leaves
/// a gap. The whole board is first moved so that the pad's clearance boundary lies at the
/// issue's y = 98.3 mm, directly above the issue's via center (#1177). With an overlap of
/// 2 nm, the via's offset circle (radius 500 002 nm) meets that line as in the report.
fn via_tangent_to_a_foreign_pad(overlap_nm: i64) -> Session {
    let mut s = fixture(Connection::Thermal, 0);
    let zone_net = view(&s).zones()[0].net;
    let foreign_pad = |s: &Session| {
        let v = view(s);
        obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(zone_net)).unwrap()
    };
    let pad = foreign_pad(&s);
    assert_eq!(pad.clearance_nm, 200_000);
    let margin = pad.clearance_nm + CLEARANCE_RESERVE_NM;
    let [x0, y0, x1, _] = pad.object.contour.bounds();
    let dx = TANGENT_VIA_NM[0] - ((x0 + x1) / 2.).round() as i64;
    // The pad's clearance boundary, `margin` below its copper, lands on y = 98.3 mm.
    let dy = (TANGENT_VIA_NM[1] + 500_000 + margin) - y0.round() as i64;
    let v = view(&s);
    let items = json!({
        "footprints": v.footprints().map(|footprint| footprint.id).collect::<Vec<_>>(),
        "drawings": v.drawings().into_iter().map(|drawing| drawing.id).collect::<Vec<_>>(),
        "zones": v.zones().iter().map(|zone| zone.id).collect::<Vec<_>>(),
    });
    let board = v.target.board;
    s.apply(crate::board::movement::MOVE_ITEMS, &json!({"board":board,"items":items,"dx_nm":dx,"dy_nm":dy,"expected_revision":s.revision()}))
        .unwrap();

    let pad = foreign_pad(&s);
    let keepout_bottom = pad.object.contour.bounds()[1] - margin as f64;
    let via_y = (keepout_bottom - (300_000 + margin) as f64).round() as i64 + overlap_nm;
    let target = view(&s).net_class_target_for_copper(&pad.object.name).unwrap().unwrap();
    s.apply(
        crate::ADD_VIA,
        &json!({"at":{"x_nm":TANGENT_VIA_NM[0],"y_nm":via_y},"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000,
        "expected_revision":s.revision()}),
    )
    .unwrap();
    let v = view(&s);
    let via = v.vias()[0].id.to_string();
    let via = obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.object.name == via).unwrap();
    assert_eq!(via.object.contour.bounds()[3], (via_y + 300_000) as f64, "the via's copper radius is 0.3 mm");
    assert!(via.net != Some(zone_net));
    s
}

/// #1177: a via's clearance offset exactly tangent to a foreign pad's clearance boundary, or
/// overlapping or missing it by a nanometre or two, fills. The fill joins the zone's pads and
/// keeps both clearances (checked 10 nm inside them, away from the tangency itself), and
/// stays within the retry growth of the via's clearance boundary.
#[test]
fn a_via_clearance_tangent_to_a_pad_clearance_fills_and_connects() {
    let largest_growth = *cuts::TANGENT_RETRY_GROWTH_NM.last().unwrap();
    for overlap_nm in [-1, 0, 1, 2] {
        let s = via_tangent_to_a_foreign_pad(overlap_nm);
        let v = view(&s);
        let fill = compute(v).unwrap_or_else(|error| panic!("overlap {overlap_nm} nm: {error}"));
        assert!(fill.problems.iter().all(|p| p.kind != ProblemKind::Unavailable), "overlap {overlap_nm} nm: {:?}", fill.problems);
        assert!(!fill.zones[0].islands.is_empty(), "overlap {overlap_nm} nm");
        assert!(
            v.ratsnest_with_copper(&fill.copper).unwrap().lines.len() < v.ratsnest().unwrap().lines.len(),
            "overlap {overlap_nm} nm: the pour joins the zone's pads"
        );
        let zone_net = fill.zones[0].net;
        let via = v.vias()[0].id.to_string();
        for other in obstacles(v, &BoardGeometry::new(v))
            .unwrap()
            .into_iter()
            .filter(|o| o.net != Some(zone_net) && o.object.layers.contains(&fill.zones[0].layer))
        {
            for island in &fill.zones[0].islands {
                assert!(
                    !intersects_copper(&island.region, &other.object.contour, 199_990).unwrap(),
                    "overlap {overlap_nm} nm: clearance to {}",
                    other.object.name
                );
            }
            if other.object.name == via {
                // Below the via, away from the pad, copper returns within the largest retry growth.
                let [x, _, _, _] = other.object.contour.bounds();
                let below = [(x + 300_000.) as i64, other.object.at.y_nm - 500_002 - largest_growth - 1_000];
                assert!(fill.zones[0].islands.iter().any(|island| island.region.contains(below).unwrap() == Some(true)), "overlap {overlap_nm} nm");
            }
        }
    }
}

/// #1177 at the planar level, at the issue's coordinates: the via's clearance circle
/// (radius 500 002 nm about (101.7, 97.8) mm) against a straight boundary near y = 98.3 mm.
/// The line is the edge of another cut above the circle, the edge of the stock, or the edge
/// of a cut below it that the circle's cap pokes through. Each subtraction succeeds, keeps
/// the cuts out of the copper and removes at most the largest retry growth beyond them.
#[test]
fn clearance_cuts_tangent_to_another_boundary_subtract() {
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    let [cx, cy] = TANGENT_VIA_NM;
    let radius = 500_002;
    let largest_growth = *cuts::TANGENT_RETRY_GROWTH_NM.last().unwrap();
    for line in [-2, -1, 0, 1, 2].map(|d| 98_300_000 + d) {
        let circle = Regions::rounded_core(&[[cx, cy]], radius as f64).unwrap();
        let cases = [
            (
                "cut above",
                rect(95_000_000, 92_000_000, 108_000_000, 104_000_000),
                vec![rect(99_000_000, line, 104_400_000, 99_300_000), circle.clone()],
            ),
            ("stock edge", rect(95_000_000, 92_000_000, 108_000_000, line), vec![circle.clone()]),
            (
                "cut below",
                rect(95_000_000, 92_000_000, 108_000_000, 104_000_000),
                vec![rect(99_000_000, 96_000_000, 104_400_000, line), circle.clone()],
            ),
        ];
        for (name, stock, cutters) in cases {
            let found = Cuts::new(cutters.clone()).subtract_zone_clearances(stock.clone(), None).unwrap_or_else(|e| panic!("{name} at {line}: {e}"));
            assert!(!found.is_empty(), "{name} at {line}");
            // Inside every cut, including the circle's cap above the line, there is no copper.
            for point in [[cx, cy], [cx, cy + radius - 10], [cx - radius + 10, cy]] {
                assert_eq!(found.contains(point).unwrap(), Some(false), "{name} at {line}: {point:?}");
            }
            // Beside the circle, copper returns within the largest retry growth.
            let beside = [cx + radius + largest_growth + 1_000, cy - 200_000];
            if name != "cut below" {
                assert_eq!(found.contains(beside).unwrap(), Some(true), "{name} at {line}");
            }
            // The cut below contains the whole circle except a cap at most 4 nm high above the
            // line (well inside the 1e7 nm² tolerance), so only its rectangle removes area;
            // summing both would count the overlap twice.
            let removing = if name == "cut below" { &cutters[..1] } else { &cutters[..] };
            let cut_area: f64 = removing.iter().map(|cut| cut.area().unwrap().value_nm2).sum();
            let perimeter = 2. * std::f64::consts::PI * radius as f64 + 2. * (5_400_000. + 4_000_000.);
            let expected = stock.area().unwrap().value_nm2 - cut_area;
            let found_area = found.area().unwrap().value_nm2;
            assert!(found_area <= expected + 1e7, "{name} at {line}: {found_area} > {expected}");
            if name != "cut below" {
                assert!(found_area >= expected - perimeter * largest_growth as f64 - 1e7, "{name} at {line}: {found_area} < {expected}");
            }
        }
    }
}

/// A pair-only edit changes the actual pour, without changing either net's unary minimum.
#[test]
fn class_pair_spacing_refills_after_removal_undo_and_reopen() {
    use crate::{
        net_classes,
        nets::{ClassTarget, SET_CLASSES},
    };
    let (mut s, via) = foreign_via_in_a_zone(None);
    let foreign = s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "Wide").unwrap().id;
    s.apply(
        net_classes::CREATE,
        &json!({"name":"Plane","rules":{},"clearance_to":{(foreign.to_string()):1_200_000},"expected_revision":s.revision()}),
    )
    .unwrap();
    let project = s.project().unwrap();
    let plane = project.net_classes().definitions.iter().find(|class| class.name == "Plane").unwrap().id;
    let target = ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: view(&s).zones()[0].net };
    s.apply(SET_CLASSES, &json!({"target":target,"classes":[plane],"expected_revision":s.revision()})).unwrap();
    let verify = |s: &mut Session, minimum| {
        assert!(view(s).filled_zones().is_none());
        s.execute(REFILL_ZONES, &json!({})).unwrap();
        let v = view(s);
        let fill = v.filled_zones().unwrap().unwrap();
        let item = obstacles(v, &BoardGeometry::new(v)).unwrap().into_iter().find(|o| o.object.name == via.to_string()).unwrap();
        let within = |gap| fill.zones[0].islands.iter().any(|island| intersects_copper(&island.region, &item.object.contour, gap).unwrap());
        assert!(!within(minimum));
        assert!(within(minimum + 50_000));
    };
    verify(&mut s, 1_200_000);
    s.apply(net_classes::UPDATE, &json!({"class":plane,"name":"Plane","rules":{},"clearance_to":{},"expected_revision":s.revision()})).unwrap();
    verify(&mut s, 600_000);
    s.apply("edit.undo", &json!(null)).unwrap();
    verify(&mut s, 1_200_000);
    let docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
    verify(&mut s, 1_200_000);
}

/// Give the fixture's zone a hatch through the command, like a person would.
fn set_hatch(s: &mut Session, hatch: serde_json::Value) -> Result<u64, CommandError> {
    let (zone, mut options) = {
        let zone = &view(s).zones()[0];
        (zone.id, json!(zone.options))
    };
    options["hatch"] = hatch;
    if options["hatch"].is_null() {
        options.as_object_mut().unwrap().remove("hatch");
    }
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()}))
}

/// A grid too fine for its zone makes the board's fill unavailable, and the finding is on that
/// zone rather than the first one, so it leads to the setting to change.
#[test]
fn a_hatch_too_fine_for_its_zone_is_reported_on_that_zone() {
    let mut s = fixture(Connection::Solid, 0);
    let net = view(&s).zones()[0].net;
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_ZONE, &json!({"layer":copper_layers(&s)[1],"net":net,"points":points,"expected_revision":s.revision()})).unwrap();
    let (first, later) = (view(&s).zones()[0].id, view(&s).zones()[1].id);
    let hatch = crate::board::zones::Hatch { line_width_nm: 150_000, gap_nm: 100_000, angle_mdeg: 0 };
    let options = Options { hatch: Some(hatch), ..view(&s).zones()[1].options.clone() };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":later,"options":options,"expected_revision":s.revision()})).unwrap();
    let Err(message) = compute(view(&s)) else { panic!("a grid this fine is refused") };
    assert!(message.contains("Use a larger gap or wider lines"), "{message}");
    let problems = unavailable(view(&s), message);
    assert_eq!(problems.iter().map(|problem| problem.zone).collect::<Vec<_>>(), [later]);
    assert_eq!(unavailable(view(&s), "Copper fill changed during design check.".into())[0].zone, first);
}

/// A hatched zone with thermal or solid pads, a foreign track and a via joins the same copper as
/// the solid one, passes the design check, pours identically again and writes the same copper to
/// Gerber. Its format is dropped with the hatch.
#[test]
fn a_hatched_zone_connects_and_checks_like_a_solid_one() {
    for connection in [Connection::Solid, Connection::Thermal] {
        let mut s = fixture(connection, 0);
        let plain = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
        let solid = compute(view(&s)).unwrap();
        let lines = view(&s).ratsnest_with_copper(&solid.copper).unwrap().lines.len();
        let findings = json!(view(&s).check_design(view(&s).effective_rules().values).counts);

        set_hatch(&mut s, json!({"line_width_nm":250_000,"gap_nm":750_000,"angle_mdeg":45_000})).unwrap();
        let hatched = compute(view(&s)).unwrap();
        assert!(hatched.problems.is_empty(), "{:?}", hatched.problems);
        assert_eq!(hatched.zones[0].islands.len(), solid.zones[0].islands.len());
        for (grid, full) in hatched.zones[0].islands.iter().zip(&solid.zones[0].islands) {
            assert_eq!(grid.contacts, full.contacts);
            assert!(clip(&grid.region, &full.region, Operation::Difference).unwrap().is_empty(), "openings only remove copper");
        }
        let area = |fill: &Fill| fill.zones[0].islands.iter().map(|island| island.region.area().unwrap().value_nm2).sum::<f64>();
        assert!(area(&hatched) < area(&solid) * 0.7, "{} of {}", area(&hatched), area(&solid));
        assert_eq!(view(&s).ratsnest_with_copper(&hatched.copper).unwrap().lines.len(), lines);
        assert_eq!(json!(view(&s).check_design(view(&s).effective_rules().values).counts), findings);
        let again = compute(view(&s)).unwrap();
        assert!(hatched.zones[0].islands.iter().zip(&again.zones[0].islands).all(|(a, b)| a.region == b.region));
        for island in &hatched.zones[0].islands {
            let frame = crate::board::origin::Frame::BOARD_ZERO;
            super::super::fabrication::check_pour_island(&island.region, frame).map_err(|refusal| refusal.reason).unwrap();
        }

        let saved = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
        let path = crate::persistence::test_board_path(&saved);
        assert!(String::from_utf8_lossy(&saved[&path]).contains("pcbcraft-board/95"));
        let reopened = crate::persistence::decode_documents(&saved).unwrap();
        assert_eq!(crate::persistence::encode_documents(reopened).unwrap(), saved);
        // A board whose pad overrides were all reset keeps that marker while a zone is hatched.
        let mut marked = (*s.snapshot().unwrap()).clone();
        std::sync::Arc::make_mut(&mut marked.board).pad_override_format = true;
        let marked = crate::persistence::encode_documents(std::sync::Arc::new(marked)).unwrap();
        assert!(crate::persistence::decode_documents(&marked).unwrap().board.pad_override_format);
        let mut older = saved.clone();
        older.insert(path.clone(), String::from_utf8_lossy(&saved[&path]).replacen("pcbcraft-board/95", "pcbcraft-board/88", 1).into_bytes());
        assert!(crate::persistence::decode_documents(&older).unwrap_err().contains("board format"));
        // A non-default removal limit takes format 102 while preserving the hatched zone.
        let mut with_limit = (*s.snapshot().unwrap()).clone();
        std::sync::Arc::make_mut(&mut with_limit.board).removal_limit = Some(4);
        let with_limit = crate::persistence::encode_documents(std::sync::Arc::new(with_limit)).unwrap();
        assert!(String::from_utf8_lossy(&with_limit[&path]).contains("pcbcraft-board/102"));
        let reopened_limit = crate::persistence::decode_documents(&with_limit).unwrap();
        assert_eq!(reopened_limit.board.removal_limit, Some(4));
        assert_eq!(crate::persistence::encode_documents(reopened_limit).unwrap(), with_limit);
        // Hatched zones coexist with drill and slot limits under format 98 and return to 95 on reset.
        let board = s.project().unwrap().board_target().unwrap().board;
        let with_limits = crate::board::rules::Values { min_non_plated_drill_nm: 300_000, ..Default::default() };
        s.apply(crate::board::rules::SET_RULES, &crate::board::rules::set_rules_params(board, s.revision(), Some(with_limits))).unwrap();
        let combined = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&combined[&path]).contains("pcbcraft-board/98"));
        assert_eq!(crate::persistence::encode_documents(crate::persistence::decode_documents(&combined).unwrap()).unwrap(), combined);
        s.apply("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), saved);
        set_hatch(&mut s, serde_json::Value::Null).unwrap();
        assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    }
}

/// Another net's zone with a lower priority keeps clear of the hatched zone as a whole, so it
/// never pours into its openings.
#[test]
fn foreign_zones_stay_out_of_the_openings() {
    let mut s = fixture(Connection::Solid, 0);
    set_hatch(&mut s, json!({"line_width_nm":250_000,"gap_nm":3_000_000})).unwrap();
    let (net, layer, zone) = {
        let zone = &view(&s).zones()[0];
        (zone.net, zone.layers[0], zone.clone())
    };
    let high = Options { priority: 1, ..zone.options.clone() };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone.id,"options":high,"expected_revision":s.revision()})).unwrap();
    let alone = compute(view(&s)).unwrap();
    let geometry = BoardGeometry::new(view(&s));
    let other = obstacles(view(&s), &geometry).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(net)).unwrap();
    let target = view(&s).net_class_target_for_copper(&other.object.name).unwrap().unwrap();
    s.apply(ADD_ZONE, &json!({"target":target,"layer":layer,"points":zone.points,"options":Options{connection:Connection::Solid,..Options::default()},"expected_revision":s.revision()})).unwrap();
    let result = compute(view(&s)).unwrap();
    let low = result.zones.iter().find(|filled| filled.net != net).unwrap();
    for opening in alone.zones[0].islands.iter().flat_map(|island| island.region.boundaries().unwrap()).flat_map(|boundary| boundary.holes) {
        let corners: Vec<_> = opening
            .iter()
            .map(|edge| match edge {
                pcbcraft_geometry::planar::Edge::Line { start_nm } | pcbcraft_geometry::planar::Edge::Arc { start_nm, .. } => *start_nm,
            })
            .collect();
        if corners.len() != 4 {
            continue;
        }
        let middle = [0, 1].map(|axis| (corners.iter().map(|corner| corner[axis]).sum::<f64>() / 4.) as i64);
        assert!(low.islands.iter().all(|island| island.region.contains(middle).unwrap() != Some(true)), "{middle:?}");
    }
}

/// A hatched island that the zone's settings remove leaves no clearance behind: another net's zone
/// pours there as if the hatched zone had never reached it.
#[test]
fn a_removed_hatched_island_does_not_hold_other_zones_back() {
    let mut s = two_islands(true);
    set_hatch(&mut s, json!({"line_width_nm":250_000,"gap_nm":750_000})).unwrap();
    let zone = view(&s).zones()[0].clone();
    let high = Options { priority: 1, ..zone.options.clone() };
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone.id,"options":high,"expected_revision":s.revision()})).unwrap();
    let other = {
        let geometry = BoardGeometry::new(view(&s));
        obstacles(view(&s), &geometry).unwrap().into_iter().find(|o| o.pad && o.net.is_some() && o.net != Some(zone.net)).unwrap().object.name
    };
    let target = view(&s).net_class_target_for_copper(&other).unwrap().unwrap();
    s.apply(ADD_ZONE, &json!({"target":target,"layer":zone.layers[0],"points":zone.points,"options":Options{connection:Connection::Solid,..Options::default()},"expected_revision":s.revision()})).unwrap();
    let result = compute(view(&s)).unwrap();
    assert_eq!(result.zones.iter().find(|filled| filled.net == zone.net).unwrap().dropped, 1);
    let low = result.zones.iter().find(|filled| filled.net != zone.net).unwrap();
    assert!(low.islands.iter().any(|island| island.region.contains([50_000_000, 15_000_000]).unwrap() == Some(true)), "{:?}", low.removed);
}

/// Lines thinner than the board's minimum track, an angle of a quarter turn and a missing gap are
/// refused and change nothing.
#[test]
fn unusable_hatches_are_refused() {
    let mut s = fixture(Connection::Solid, 0);
    let revision = s.revision();
    let error = set_hatch(&mut s, json!({"line_width_nm":100_000,"gap_nm":500_000})).unwrap_err().to_string();
    assert!(error.contains("narrower than the board's minimum track width of 0.15 mm"), "{error}");
    for hatch in [json!({"line_width_nm":250_000,"gap_nm":500_000,"angle_mdeg":90_000}), json!({"line_width_nm":250_000})] {
        assert!(matches!(set_hatch(&mut s, hatch).unwrap_err(), CommandError::InvalidParams(_)));
    }
    assert_eq!(s.revision(), revision);
}

/// A foreign via standing inside one opening of a hatched zone keeps a border, and the rest of
/// that opening is still cut rather than poured solid.
#[test]
fn a_hatch_opening_around_a_foreign_via_is_still_cut() {
    let (mut s, _) = foreign_via_in_a_zone(None);
    // 0.3 mm lines and an 8 mm gap: the via at (12, 20) mm sits inside the opening
    // (8.45..16.45, 16.75..24.75) mm with its 1.2 mm border clear of the opening's edges.
    set_hatch(&mut s, json!({"line_width_nm":300_000,"gap_nm":8_000_000,"angle_mdeg":0})).unwrap();
    let fill = compute(view(&s)).unwrap();
    assert!(fill.problems.is_empty(), "{:?}", fill.problems);
    let cell = Regions::polygon(&[[8_450_000, 16_750_000], [16_450_000, 16_750_000], [16_450_000, 24_750_000], [8_450_000, 24_750_000]]).unwrap();
    let inside: f64 = fill.zones[0]
        .islands
        .iter()
        .map(|island| clip(&island.region, &cell, Operation::Intersection).unwrap().area().unwrap().value_nm2)
        .sum::<f64>()
        / 1e12;
    assert!(inside < 16.0, "{inside} mm² of copper in a 64 mm² opening");
}
