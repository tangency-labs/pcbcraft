use super::*;

#[test]
fn placing_a_rounded_profile_keeps_its_arc_clearance() {
    let core = [[0, 0], [800_000, 0], [800_000, 400_000], [0, 400_000]];
    let origin = [-71_000_000, 42_000_000];
    let absolute = core.map(|[x, y]| [x + origin[0], y + origin[1]]);
    let local = Regions::rounded_core(&core, 210_001.5).unwrap();
    let placed = local.place_profile(origin).unwrap();
    let direct = Regions::rounded_core(&absolute, 210_001.5).unwrap();
    assert!((placed.area().unwrap().value_nm2 - direct.area().unwrap().value_nm2).abs() < 5.);
    let [x, y] = origin;
    assert_eq!(placed.contains([x - 210_001, y + 200_000]).unwrap(), Some(true));
    assert_eq!(placed.contains([x - 210_002, y + 200_000]).unwrap(), Some(false));
    assert!(local.place_profile([MAX_LENGTH_NM - 500_000, 0]).is_none());
}

#[test]
fn rigid_profile_transform_preserves_lines_curved_holes_and_winding() {
    let stock = rectangle(0, 0, 8 * MM, 6 * MM);
    let hole = Regions::circle([2 * MM, 3 * MM], 2 * MM + 1).unwrap();
    let local = stock.boolean(&hole, Operation::Difference).unwrap();
    let placed = local.transform_profile([12 * MM, 8 * MM], 30_000, true).unwrap();
    area_is(&placed, 48. - std::f64::consts::PI * 1.000_000_5_f64.powi(2));
    assert_eq!(placed.contains([15_232_051, 6_401_924]).unwrap(), Some(false));
    assert_eq!(placed.contains([13_366_025, 7_633_975]).unwrap(), Some(true));

    let boundaries = placed.boundaries().unwrap();
    let boundary = &boundaries[0];
    assert_eq!(boundary.outer.len(), 4);
    assert!(boundary.outer.iter().all(|edge| matches!(edge, Edge::Line { .. })));
    assert_eq!(boundary.holes.len(), 1);
    let mut sweep = 0.0;
    for edge in &boundary.holes[0] {
        let Edge::Arc { center_nm, radius_nm, sweep_rad, .. } = *edge else { panic!("expected a circular boundary: {edge:?}") };
        assert!((center_nm[0] - (13.5 + 3.0_f64.sqrt()) * MM as f64).abs() < 1e-6);
        assert!((center_nm[1] - (9.0 - 1.5 * 3.0_f64.sqrt()) * MM as f64).abs() < 1e-6);
        assert!((radius_nm - 1_000_000.5).abs() < 1e-6);
        sweep += sweep_rad;
    }
    assert!((sweep + std::f64::consts::TAU).abs() < 1e-12);

    let quarter_turn = local.transform_profile([12 * MM, 8 * MM], -270_000, false).unwrap();
    assert_eq!(quarter_turn.contains([9 * MM, 10 * MM]).unwrap(), Some(false));
    assert_eq!(quarter_turn.contains([11 * MM, 9 * MM]).unwrap(), Some(true));
    assert!(local.transform_profile([MAX_LENGTH_NM, 0], 30_000, true).is_err());
}

const MM: i64 = 1_000_000;

/// Original rectangular profiles in nanometres, independent of kernel-generated expectations.
fn rectangle(x: i64, y: i64, width: i64, height: i64) -> Regions {
    Regions::polygon(&[[x, y], [x + width, y], [x + width, y + height], [x, y + height]]).unwrap()
}

/// Closed-form area in mm²; the adapter reports nm² and a separate numerical bound.
fn area_is(regions: &Regions, expected_mm2: f64) {
    let area = regions.area().unwrap();
    assert!((area.value_nm2 / 1e12 - expected_mm2).abs() < 1e-7, "{area:?}, expected {expected_mm2} mm²");
    assert!(area.error_bound_nm2.is_finite() && area.error_bound_nm2 >= 0.);
}

#[test]
fn circular_clearance_is_a_hole_with_exact_curved_area() {
    let board = rectangle(0, 0, 10 * MM, 10 * MM);
    let land = Regions::circle([5 * MM, 5 * MM], 2 * MM).unwrap();
    let fill = board.boolean(&land, Operation::Difference).unwrap();
    area_is(&fill, 100. - std::f64::consts::PI);
    assert_eq!(fill.contains([5 * MM, 5 * MM]).unwrap(), Some(false));
    assert_eq!(fill.contains([2 * MM, 5 * MM]).unwrap(), Some(true));
    assert_eq!(fill.contains([0, 5 * MM]).unwrap(), None);
    assert_eq!(fill.regions[0].holes.len(), 1);
    assert!(fill.regions[0].holes[0].segs.iter().all(|s| matches!(s, solidcore_record::Seg2::Arc { .. })));
    // A Boolean is immutable: making the void did not change either operand.
    area_is(&board, 100.);
    area_is(&land, std::f64::consts::PI);
}

/// Boundaries expose the exact stored lines and circle in nanometres, with no chords.
#[test]
fn boundaries_report_exact_lines_and_arcs_in_nanometres() {
    let fill = rectangle(0, 0, 10 * MM, 10 * MM).boolean(&Regions::circle([4 * MM, 5 * MM], 2 * MM + 1).unwrap(), Operation::Difference).unwrap();
    let boundaries = fill.boundaries().unwrap();
    assert_eq!(boundaries.len(), 1);
    let corners: Vec<_> = boundaries[0]
        .outer
        .iter()
        .map(|edge| match *edge {
            Edge::Line { start_nm } => start_nm.map(|v| v.round() as i64),
            Edge::Arc { .. } => panic!("the outer loop is straight: {edge:?}"),
        })
        .collect();
    assert_eq!(corners.len(), 4);
    for corner in [[0, 0], [10 * MM, 0], [10 * MM, 10 * MM], [0, 10 * MM]] {
        assert!(corners.contains(&corner), "{corner:?} in {corners:?}");
    }
    assert_eq!(boundaries[0].holes.len(), 1);
    let mut sweep = 0.;
    for edge in &boundaries[0].holes[0] {
        let Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } = *edge else { panic!("the hole is circular: {edge:?}") };
        assert!((center_nm[0] - 4e6).abs() < 1e-6 && (center_nm[1] - 5e6).abs() < 1e-6, "{center_nm:?}");
        assert!((radius_nm - 1_000_000.5).abs() < 1e-6, "the half-nanometre radius is kept: {radius_nm}");
        assert!(((start_nm[0] - center_nm[0]).hypot(start_nm[1] - center_nm[1]) - radius_nm).abs() < 1e-6);
        assert!(sweep_rad < 0., "holes run clockwise: {sweep_rad}");
        sweep += sweep_rad;
    }
    assert!((sweep + std::f64::consts::TAU).abs() < 1e-12, "the arcs close one full circle: {sweep}");
    assert!(Regions::default().boundaries().unwrap().is_empty());
}

#[test]
fn crossing_obstacle_splits_material_and_islands_keep_holes() {
    let board = rectangle(0, 0, 10 * MM, 10 * MM);
    let cut = rectangle(4 * MM, -MM, 2 * MM, 12 * MM);
    let hole = Regions::circle([2 * MM, 5 * MM], MM).unwrap();
    let fill = board.boolean(&cut, Operation::Difference).unwrap().boolean(&hole, Operation::Difference).unwrap();
    assert_eq!(fill.region_count(), 2);
    area_is(&fill, 80. - std::f64::consts::PI / 4.);
    assert_eq!(fill.islands().map(|r| r.regions[0].holes.len()).sum::<usize>(), 1);
    assert!(fill.boolean(&cut, Operation::Intersection).unwrap().is_empty());
}

#[test]
fn expansion_has_round_corners_and_erosion_retains_material_side() {
    let board = rectangle(0, 0, 10 * MM, 10 * MM);
    area_is(&board.offset(MM).unwrap(), 140. + std::f64::consts::PI);
    area_is(&board.offset(-MM).unwrap(), 64.);
    assert_eq!(board.offset(0).unwrap(), board);
    assert!(Regions::default().offset(MM).unwrap().is_empty());
}

#[test]
fn holes_shrink_on_expansion_and_grow_on_erosion() {
    let board = rectangle(0, 0, 10 * MM, 10 * MM);
    let hole = Regions::circle([5 * MM, 5 * MM], 4 * MM).unwrap();
    let donut = board.boolean(&hole, Operation::Difference).unwrap();
    area_is(&donut.offset(MM).unwrap(), 140.);
    area_is(&donut.offset(-MM).unwrap(), 64. - 9. * std::f64::consts::PI);
}

#[test]
fn inward_offset_can_split_a_narrow_neck() {
    let points = [
        [0, 0],
        [4_000_000, 0],
        [4_000_000, 1_500_000],
        [6_000_000, 1_500_000],
        [6_000_000, 0],
        [10_000_000, 0],
        [10_000_000, 4_000_000],
        [6_000_000, 4_000_000],
        [6_000_000, 2_500_000],
        [4_000_000, 2_500_000],
        [4_000_000, 4_000_000],
        [0, 4_000_000],
    ];
    let outline = Regions::polygon(&points).unwrap();
    let inset = outline.offset(-600_000).unwrap();
    assert_eq!(inset.region_count(), 2);
    assert_eq!(inset.contains([5 * MM, 2 * MM]).unwrap(), Some(false));
    assert_eq!(inset.contains([2 * MM, 2 * MM]).unwrap(), Some(true));
}

#[test]
fn odd_diameters_keep_half_nanometre_radius_and_large_coordinates_work() {
    let tiny = Regions::circle([0, 0], 10_001).unwrap();
    let area = tiny.area().unwrap().value_nm2;
    assert!((area - std::f64::consts::PI * 5_000.5_f64.powi(2)).abs() < 0.001);
    let base = MAX_LENGTH_NM - 20 * MM;
    let board = rectangle(base, base, 10 * MM, 10 * MM);
    let cut = Regions::circle([base, base + 5 * MM], 2 * MM).unwrap();
    let fill = board.boolean(&cut, Operation::Difference).unwrap();
    area_is(&fill, 100. - std::f64::consts::PI / 2.);
}

#[test]
fn empty_boolean_algebra_and_winding_are_explicit() {
    let board = rectangle(0, 0, MM, MM);
    let clockwise = Regions::polygon(&[[0, 0], [0, MM], [MM, MM], [MM, 0]]).unwrap();
    area_is(&clockwise, 1.);
    assert_eq!(board.boolean(&Regions::default(), Operation::Union).unwrap(), board);
    assert!(board.boolean(&Regions::default(), Operation::Intersection).unwrap().is_empty());
    assert!(board.boolean(&board, Operation::Difference).unwrap().is_empty());
}

#[test]
fn invalid_arguments_are_rejected_and_do_not_poison_later_calls() {
    let invalids = [
        Regions::polygon(&[[0, 0], [1, 0]]),
        Regions::polygon(&[[0, 0], [1, 0], [0, 0]]),
        Regions::circle([0, 0], 0),
        Regions::circle([MAX_LENGTH_NM, 0], 1),
        Regions::polygon(&[[MAX_LENGTH_NM + 1, 0], [0, 1], [1, 0]]),
    ];
    for result in invalids {
        assert_eq!(result.unwrap_err().code(), ErrorCode::InvalidParams);
    }
    let board = rectangle(0, 0, MM, MM);
    assert_eq!(board.contains([MAX_LENGTH_NM + 1, 0]).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_eq!(board.offset(i64::MIN).unwrap_err().code(), ErrorCode::InvalidParams);
    area_is(&board.boolean(&board, Operation::Intersection).unwrap(), 1.);
}

#[test]
fn repeated_identical_operations_return_identical_derived_profiles() {
    let board = rectangle(0, 0, 10 * MM, 10 * MM);
    let hole = Regions::circle([5 * MM, 5 * MM], 2 * MM).unwrap();
    assert_eq!(board.boolean(&hole, Operation::Difference).unwrap(), board.boolean(&hole, Operation::Difference).unwrap());
}

#[test]
fn covering_cuts_and_disjoint_intersections_produce_proved_empty_material() {
    let board = rectangle(0, 0, MM, MM);
    let cover = rectangle(-MM, -MM, 3 * MM, 3 * MM);
    assert!(board.boolean(&cover, Operation::Difference).unwrap().is_empty());
    let disjoint = rectangle(4 * MM, 0, MM, MM);
    assert!(board.boolean(&disjoint, Operation::Intersection).unwrap().is_empty());
    let touching = rectangle(MM, 0, MM, MM);
    assert!(board.boolean(&touching, Operation::Intersection).unwrap().is_empty());
}

#[test]
fn derived_coordinate_overflow_is_refused_without_changing_the_operand() {
    let board = rectangle(MAX_LENGTH_NM - MM, 0, MM, MM);
    assert_eq!(board.offset(MM).unwrap_err().code(), ErrorCode::OperationFailed);
    area_is(&board, 1.);
}

#[test]
fn expansion_removes_a_collapsed_hole_instead_of_reversing_it() {
    let board = rectangle(0, 0, 10 * MM, 10 * MM);
    let hole = Regions::circle([5 * MM, 5 * MM], 4 * MM).unwrap();
    let donut = board.boolean(&hole, Operation::Difference).unwrap();
    let expanded = donut.offset(3 * MM).unwrap();
    assert_eq!(expanded.contains([5 * MM, 5 * MM]).unwrap(), Some(true));
    area_is(&expanded, 220. + 9. * std::f64::consts::PI);
}

#[test]
fn multi_island_offset_preserves_holes_and_merges_expanding_neighbours() {
    let left = rectangle(0, 0, 4 * MM, 4 * MM);
    let hole = Regions::circle([2 * MM, 2 * MM], MM).unwrap();
    let ring = left.boolean(&hole, Operation::Difference).unwrap();
    let right = rectangle(5 * MM, 0, 4 * MM, 4 * MM);
    let separate = ring.boolean(&right, Operation::Union).unwrap();
    assert_eq!(separate.region_count(), 2);
    let expanded = separate.offset(200_000).unwrap();
    assert_eq!(expanded.region_count(), 2);
    assert_eq!(expanded.contains([2 * MM, 2 * MM]).unwrap(), Some(false));
    let merged = separate.offset(600_000).unwrap();
    assert_eq!(merged.region_count(), 1);
    assert_eq!(merged.contains([4_500_000, 2 * MM]).unwrap(), Some(true));
    assert_eq!(merged.contains([2 * MM, 2 * MM]).unwrap(), Some(true));
    area_is(&separate, 32. - std::f64::consts::PI / 4.);
}

#[test]
fn physical_capsule_and_rounded_land_use_the_original_core_and_radius() {
    let capsule = Regions::rounded_core(&[[0, 0], [2 * MM, 0], [2 * MM, 0], [0, 0]], 500_000.5).unwrap();
    let r = 0.5000005;
    area_is(&capsule, 4. * r + std::f64::consts::PI * r * r);
    let rounded = Regions::rounded_core(&[[0, 0], [2 * MM, 0], [2 * MM, MM], [0, MM]], 100_000.).unwrap();
    area_is(&rounded, 2. + 0.6 + std::f64::consts::PI * 0.01);
}

#[test]
fn shared_mesher_draws_a_planar_hole_without_covering_its_center() {
    let hole = rectangle(0, 0, 10 * MM, 10 * MM).boolean(&Regions::circle([5 * MM, 5 * MM], 2 * MM).unwrap(), Operation::Difference).unwrap();
    let mesh = hole.display_mesh(5_000).unwrap();
    assert!(!mesh.triangles.is_empty());
    let cross = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    for [a, b, c] in mesh.triangles {
        let (a, b, c) = (mesh.vertices_nm[a as usize], mesh.vertices_nm[b as usize], mesh.vertices_nm[c as usize]);
        let signs = [cross(a, b, [5e6, 5e6]), cross(b, c, [5e6, 5e6]), cross(c, a, [5e6, 5e6])];
        assert!(signs.iter().any(|v| *v < 0.) && signs.iter().any(|v| *v > 0.), "a display triangle covers the clearance hole");
    }
}

#[test]
fn nanometre_clearance_guard_survives_clipping_near_the_boundary() {
    let outer = rectangle(-2 * MM, -2 * MM, 4 * MM, 4 * MM);
    let keepout = Regions::circle([0, 0], 1_400_004).unwrap();
    let copper = outer.boolean(&keepout, Operation::Difference).unwrap();
    assert_eq!(copper.contains([699_999, 0]).unwrap(), Some(false));
    assert_eq!(copper.contains([700_001, 0]).unwrap(), Some(false));
    assert_eq!(copper.contains([700_004, 0]).unwrap(), Some(true));
    let forbidden = Regions::circle([0, 0], 1_400_000).unwrap();
    assert!(copper.boolean(&forbidden, Operation::Intersection).unwrap().is_empty());
}

/// Independent kernel copies preserve holes and a separate island inside a hole; warming,
/// cloning and serializing a source never adopt a Boolean operation's changed material.
#[test]
fn prepared_operands_preserve_nested_material_and_transport() {
    let outer = rectangle(0, 0, 10 * MM, 10 * MM);
    let void = rectangle(2 * MM, 2 * MM, 6 * MM, 6 * MM);
    let ring = outer.boolean(&void, Operation::Difference).unwrap();
    let center = rectangle(4 * MM, 4 * MM, 2 * MM, 2 * MM);
    let nested = ring.boolean(&center, Operation::Union).unwrap();
    let bytes = nested.worker_bytes().unwrap();
    let clone = nested.clone();
    area_is(&clone.boolean(&void, Operation::Intersection).unwrap(), 4.);
    area_is(&clone.boolean(&center, Operation::Difference).unwrap(), 64.);
    area_is(&nested, 68.);
    assert_eq!(nested.worker_bytes().unwrap(), bytes);
    let decoded = Regions::from_worker_bytes(&bytes).unwrap();
    assert_eq!(nested, decoded);
    area_is(&decoded.boolean(&void, Operation::Intersection).unwrap(), 4.);
    // The kernel mesher consumes the shared prepared body, which must stay usable.
    assert!(!kernel::display_mesh(&clone, 5_000).unwrap().triangles.is_empty());
    assert_eq!(clone.worker_bytes().unwrap(), bytes);
}

/// Concurrent consumers may populate geometry memos, but each operation owns an independent
/// body and kernel. Sharing a prepared source must not change its represented material.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn prepared_operands_support_concurrent_independent_operations() {
    let source = rectangle(0, 0, 10 * MM, 10 * MM).boolean(&Regions::circle([5 * MM, 5 * MM], 2 * MM).unwrap(), Operation::Difference).unwrap();
    let bytes = source.worker_bytes().unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let source = &source;
            scope.spawn(move || {
                let probe = rectangle(0, 0, MM, MM);
                area_is(&source.boolean(&probe, Operation::Intersection).unwrap(), 1.);
                assert!(source.boolean(&Regions::circle([5 * MM, 5 * MM], MM).unwrap(), Operation::Intersection).unwrap().is_empty());
            });
        }
    });
    assert_eq!(source.worker_bytes().unwrap(), bytes);
    area_is(&source, 100. - std::f64::consts::PI);
}

/// A track's clearance edge passing 2 nm from the point where a pad clearance's corner arc
/// meets its straight side, as two foreign obstacles produce with the fill's clearance reserve
/// (a 0.5 mm track entering a 0603 land on a real board). SolidCore resolves the crossing
/// onto the arc's end vertex within its internal zone tolerance but keeps the arc's full sweep,
/// so the loop read back has a 2 nm gap; it must still be read as closed material.
#[test]
fn intersection_within_kernel_zone_tolerance_of_an_arc_end_reads_back_closed() {
    let land =
        Regions::rounded_core(&[[81_150_000, 98_525_000], [81_550_000, 98_525_000], [81_550_000, 99_075_000], [81_150_000, 99_075_000]], 500_002.)
            .unwrap();
    let track = Regions::rounded_core(&[[81_000_000, 99_150_000], [81_000_000, 111_720_000]], 550_002.).unwrap();
    let union = Regions::union_all(&[land.clone(), track.clone()]).unwrap();
    assert_eq!(union.region_count(), 1);
    let shared = land.boolean(&track, Operation::Intersection).unwrap();
    let [u, l, t, s] = [&union, &land, &track, &shared].map(|r| r.area().unwrap().value_nm2);
    assert!((u - (l + t - s)).abs() < 1e3, "union {u} nm² != {l} + {t} - {s}");
    let pair = land.boolean(&track, Operation::Union).unwrap();
    // The fill feeds such results back to the kernel from their profiles (worker transport,
    // batch unions), where vertices are merged within the kernel's own zone tolerance.
    let reread = Regions::from_worker_bytes(&pair.worker_bytes().unwrap()).unwrap();
    assert_eq!(reread.region_count(), 1);
    let board = rectangle(70 * MM, 90 * MM, 20 * MM, 30 * MM);
    let copper = board.boolean(&reread, Operation::Difference).unwrap();
    area_is(&copper, 600. - u / 1e12);
    let again = Regions::union_all(&[reread, rectangle(75 * MM, 95 * MM, MM, MM)]).unwrap();
    assert_eq!(again.region_count(), 2);
}

/// The profile-basis Boolean must not depend on the native kernel body retained when
/// a 2 nm arc-end crossing was snapped during readback.
#[test]
fn zone_profile_fallback_ignores_readback_cache_history() {
    let land =
        Regions::rounded_core(&[[81_150_000, 98_525_000], [81_550_000, 98_525_000], [81_550_000, 99_075_000], [81_150_000, 99_075_000]], 500_002.)
            .unwrap();
    let track = Regions::rounded_core(&[[81_000_000, 99_150_000], [81_000_000, 111_720_000]], 550_002.).unwrap();
    let mask = kernel::boolean(&land, &track, Operation::Union).unwrap();
    let stock = rectangle(70 * MM, 90 * MM, 20 * MM, 30 * MM);
    let warm = kernel::boolean(&stock, &mask, Operation::Difference).unwrap();
    let cold_profile = |regions: &Regions| Regions { regions: regions.regions.clone(), assembled: regions.assembled, ..Regions::default() };
    let cold = cold_profile(&warm);
    assert!(warm.prepared.get().is_some());
    assert!(cold.prepared.get().is_none());
    let oblique = Regions::rounded_core(&[[81_450_000, 99_550_000], [81_730_000, 99_650_000]], 80_000.5).unwrap();
    let horizontal = Regions::rounded_core(&[[81_450_000, 99_495_002], [81_730_000, 99_495_002]], 80_000.5).unwrap();
    for op in [Operation::Difference, Operation::Intersection] {
        // Direct kernel control proves the historical difference and the common profile fallback.
        assert_ne!(kernel::boolean(&oblique, &warm, op).unwrap(), kernel::boolean(&oblique, &cold, op).unwrap());
        assert_eq!(kernel::profile_boolean(&oblique, &warm, op).unwrap(), kernel::profile_boolean(&oblique, &cold, op).unwrap());
        // Compare the first use of a cold profile and reuse of its profile cache.
        let fresh = cold_profile(&warm);
        let expected = horizontal.boolean_from_profiles(&fresh, op).unwrap();
        assert!(fresh.prepared.get().is_some(), "the public overlay must exercise the fallback");
        assert!(expected.prepared.get().is_none(), "a profile-basis result must not retain raw kernel output");
        for operand in [&warm, &cold, &fresh] {
            assert_eq!(horizontal.boolean_from_profiles(operand, op).unwrap(), expected);
        }
    }
}

/// Simple public profile clipping stays entirely on the analytic arrangement.
#[test]
fn zone_profile_overlay_leaves_operands_unprepared() {
    let stock = rectangle(0, 0, 3 * MM, 3 * MM);
    let cut = rectangle(2 * MM, 0, 2 * MM, MM);
    let result = stock.boolean_from_profiles(&cut, Operation::Difference).unwrap();
    area_is(&result, 8.);
    assert!(stock.prepared.get().is_none());
    assert!(cut.prepared.get().is_none());
}

/// A rectangular zone edge passing through the end-cap centres of foreign track clearances,
/// so each clearance's line/arc junction lies exactly on the zone boundary, with a via
/// clearance nearby, the shape reported in #856. Every subtraction route the fill takes must
/// return the exact copper. The original failure has not been reproduced, so this covers the
/// geometry rather than proving the cause.
#[test]
fn zone_edge_through_track_clearance_end_caps_subtracts_every_way() {
    let r = 325_002.;
    let stock = rectangle(0, 0, 28 * MM, 16 * MM);
    let into_edge = Regions::rounded_core(&[[3_700_000, 2_275_000], [3_700_000, 0]], r).unwrap();
    let out_of_edge = Regions::rounded_core(&[[8_000_000, 0], [8_000_000, 1_500_000]], r).unwrap();
    let diagonal = Regions::rounded_core(&[[12_010_000, 600_000], [11_400_000, 0]], r).unwrap();
    let via = Regions::circle([1_700_000, 1_300_000], 1_000_004).unwrap();
    let cuts = [into_edge, out_of_edge, diagonal.clone(), via];

    let rm = r / 1e6;
    let half_cap = std::f64::consts::PI * rm * rm / 2.;
    let straight = 28. * 16. - (2. * rm * 2.275 + half_cap) - (2. * rm * 1.5 + half_cap) - std::f64::consts::PI * 0.500_002_f64.powi(2);
    let diagonal_mm2 = diagonal.area().unwrap().value_nm2 / 1e12;
    let check = |copper: &Regions, route: &str| {
        let area = copper.area().unwrap().value_nm2 / 1e12;
        assert!(area > straight - diagonal_mm2 && area < straight - diagonal_mm2 / 2., "{route}: {area} mm²");
        assert_eq!(copper.contains([3_700_000, 100_000]).unwrap(), Some(false), "{route}");
        assert_eq!(copper.contains([8_000_000, 100_000]).unwrap(), Some(false), "{route}");
        assert_eq!(copper.contains([3_700_000 + 400_000, 100_000]).unwrap(), Some(true), "{route}");
        assert_eq!(copper.contains([14 * MM, 8 * MM]).unwrap(), Some(true), "{route}");
    };

    let united = Regions::union_all(&cuts).unwrap();
    check(&stock.boolean(&united, Operation::Difference).unwrap(), "united cut");
    let mut sequential = stock.clone();
    for cut in cuts.iter().rev() {
        sequential = sequential.boolean(cut, Operation::Difference).unwrap();
    }
    check(&sequential, "individual cuts");
    if let Some(analytic) = stock.difference_many(&cuts) {
        check(&analytic, "analytic arrangement");
    }
}

/// The kernel reports a too-large profile, an empty loop and an open loop as one `Budget`
/// refusal. A refused result names which of these applies, and where an open loop's
/// widest gap is, instead of the kernel's variant name (#856).
#[test]
fn refused_results_say_what_was_wrong_instead_of_budget() {
    use solidcore_record::Seg2;
    let line = |a: [f64; 2], b: [f64; 2]| Seg2::Line { a: Vec2::new(a[0], a[1]), b: Vec2::new(b[0], b[1]) };
    let open = Loop2 { segs: vec![line([0., 0.], [1., 0.]), line([1.000_1, 0.], [1., 1.]), line([1., 1.], [0., 0.])] };
    let error = checked(vec![Region2 { outer: open, holes: Vec::new() }]).unwrap_err();
    let message = error.to_string();
    assert_eq!(error.code(), ErrorCode::OperationFailed);
    assert!(!message.contains("Budget"), "{message}");
    assert!(message.contains("boundary loop that does not close: its ends are 100.0 nm apart at (1.000000, 0.000000) mm"), "{message}");

    let many: Vec<_> = (0..9_000)
        .map(|i| {
            let angle = std::f64::consts::TAU * f64::from(i) / 9_000.;
            Vec2::new(angle.cos(), angle.sin())
        })
        .collect();
    let message = checked(vec![Region2 { outer: Loop2::polygon(&many), holes: Vec::new() }]).unwrap_err().to_string();
    assert!(message.contains("9000 boundary segments, more than the 8192 one profile may hold"), "{message}");

    let message = checked(vec![Region2 { outer: Loop2 { segs: Vec::new() }, holes: Vec::new() }]).unwrap_err().to_string();
    assert!(message.contains("boundary loop without edges"), "{message}");
}

/// Individually proven curved holes use one oriented face and retain the same material,
/// winding, and visible voids as the general Boolean operation.
#[test]
fn independently_enclosed_cuts_preserve_the_exact_material() {
    let stock = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
    let centers = [[2_000_000, 3_000_000], [5_000_000, 5_000_000], [8_000_000, 7_000_000]];
    let cuts = centers.map(|center| Regions::circle(center, 1_000_000).unwrap());
    let expected = stock.boolean(&Regions::union_all(&cuts).unwrap(), Operation::Difference).unwrap();
    let fast = stock.subtract_enclosed(&cuts).unwrap().unwrap();
    let measured = fast.area().unwrap().value_nm2;
    assert!((expected.area().unwrap().value_nm2 - measured).abs() < 100.);
    for center in centers {
        assert_eq!(fast.contains(center).unwrap(), Some(false));
        assert_eq!(fast.contains([center[0] + 499_990, center[1]]).unwrap(), Some(false));
        assert_eq!(fast.contains([center[0] + 500_010, center[1]]).unwrap(), Some(true));
    }

    // Force the kernel to consume the prepared face, not just the analytic profile.
    let mesh = kernel::display_mesh(&fast, 5_000).unwrap();
    assert!(!mesh.triangles.is_empty());
    let area: f64 = mesh
        .triangles
        .iter()
        .map(|indices| {
            let [a, b, c] = indices.map(|i| mesh.vertices_nm[i as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.
        })
        .sum();
    assert!((measured - area).abs() < 100_000_000_000., "{measured} vs {area}");
    assert!(stock.subtract_enclosed(&[cuts[0].clone(), cuts[0].clone()]).unwrap().is_none());
    let edge = Regions::circle([0, 6_000_000], 1_000_000).unwrap();
    assert!(stock.subtract_enclosed(&[edge]).unwrap().is_none());
}

/// Local subtraction preserves a copper island inside a closed clearance and the separate
/// foreign feature within that island. The assembled face is also usable by the kernel.
#[test]
fn enclosed_nested_cuts_keep_the_copper_between_them() {
    let stock = rectangle(0, 0, 30 * MM, 30 * MM);
    let outer = rectangle(4 * MM, 4 * MM, 12 * MM, 12 * MM);
    let inner = rectangle(6 * MM, 6 * MM, 8 * MM, 8 * MM);
    let ring = outer.boolean(&inner, Operation::Difference).unwrap();
    let dot = Regions::circle([10 * MM, 10 * MM], 2 * MM).unwrap();
    let cut = Regions::union_all(&[ring, dot]).unwrap();
    let expected = stock.boolean(&cut, Operation::Difference).unwrap();
    let actual = stock.subtract_enclosed(&[cut]).unwrap().unwrap();
    assert_eq!(actual.region_count(), 2);
    assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 1_000.);
    for (x, expected) in [(2, true), (5, false), (8, true), (10, false)] {
        assert_eq!(actual.contains([x * MM, 10 * MM]).unwrap(), Some(expected));
    }
    let probe = rectangle(7 * MM, 8 * MM, MM, MM);
    area_is(&actual.boolean(&probe, Operation::Intersection).unwrap(), 1.);
}

/// Independent source groups can have nested envelopes. A clearance inside the trapped
/// copper must cut that island, and the island must still work as a later Boolean operand.
#[test]
fn independent_cut_inside_another_groups_void_uses_the_inner_face() {
    let stock = rectangle(0, 0, 30 * MM, 30 * MM);
    let outer = rectangle(4 * MM, 4 * MM, 12 * MM, 12 * MM);
    let inner = rectangle(6 * MM, 6 * MM, 8 * MM, 8 * MM);
    let ring = outer.boolean(&inner, Operation::Difference).unwrap();
    let dot = Regions::circle([10 * MM, 10 * MM], 2 * MM).unwrap();
    let expected = stock.boolean(&Regions::union_all(&[ring.clone(), dot.clone()]).unwrap(), Operation::Difference).unwrap();
    for cuts in [[ring.clone(), dot.clone()], [dot, ring]] {
        let actual = stock.subtract_independent_enclosed(&cuts).unwrap().unwrap();
        assert_eq!(actual.region_count(), 2);
        assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 1_000.);
        for (x, retained) in [(2, true), (5, false), (8, true), (10, false)] {
            assert_eq!(actual.contains([x * MM, 10 * MM]).unwrap(), Some(retained));
        }
        let probe = rectangle(7 * MM, 8 * MM, 4 * MM, MM);
        let reference = expected.boolean(&probe, Operation::Intersection).unwrap();
        let overlap = actual.boolean(&probe, Operation::Intersection).unwrap();
        assert!((overlap.area().unwrap().value_nm2 - reference.area().unwrap().value_nm2).abs() < 1_000.);
    }
}

/// Boundary clipping can split the stock. Enclosed cuts still go in their respective
/// faces without repacking them into the boundary Boolean.
#[test]
fn independent_cuts_survive_boundary_clipping_that_splits_stock() {
    let stock = rectangle(0, 0, 20 * MM, 20 * MM);
    let crossing = rectangle(9 * MM, -MM, 2 * MM, 22 * MM);
    let stock = stock.boolean(&crossing, Operation::Difference).unwrap();
    let cuts = [[5 * MM, 10 * MM], [15 * MM, 10 * MM]].map(|p| Regions::circle(p, 2 * MM).unwrap());
    let actual = stock.subtract_independent_enclosed(&cuts).unwrap().unwrap();
    let expected = stock.boolean(&Regions::union_all(&cuts).unwrap(), Operation::Difference).unwrap();
    assert_eq!(actual.region_count(), 2);
    assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 1_000.);
    for (x, retained) in [(3, true), (5, false), (10, false), (15, false), (17, true)] {
        assert_eq!(actual.contains([x * MM, 10 * MM]).unwrap(), Some(retained));
    }
}

/// A contact box in a clearance hole or outside a diagonal edge can be rejected. Partial
/// contact, including when the contour surrounds a piece of material, must still be tested.
#[test]
fn contact_box_rejection_keeps_boundary_and_partial_contacts() {
    let stock = Regions::polygon(&[[0, 0], [12 * MM, 0], [0, 12 * MM]]).unwrap();
    let hole = Regions::circle([4 * MM, 4 * MM], 3_800_000).unwrap();
    let material = stock.subtract_enclosed(&[hole]).unwrap().unwrap();
    let may_intersect = |box_nm: [i64; 4]| material.may_intersect_box(box_nm.map(|v| v as f64)).unwrap();
    assert!(!may_intersect([3 * MM, 3 * MM, 5 * MM, 5 * MM]));
    assert!(!may_intersect([7 * MM, 7 * MM, 8 * MM, 8 * MM]));
    assert!(may_intersect([5 * MM, 4 * MM, 6 * MM, 5 * MM]));
    assert!(may_intersect([5 * MM, 6 * MM, 7 * MM, 7 * MM]));
    assert!(may_intersect([-MM, -MM, 13 * MM, 13 * MM]));
}

/// A covered hole can leave the union calculation; partial cover and exterior
/// material must remain in the Boolean operands.
#[test]
fn covered_holes_preserve_the_union_with_adjacent_cutters() {
    let plane = rectangle(0, 0, 10 * MM, 10 * MM);
    let first = Regions::circle([3 * MM, 5 * MM], MM).unwrap();
    let second = Regions::circle([7 * MM, 5 * MM], 2 * MM).unwrap();
    let holed = plane.boolean(&first, Operation::Difference).unwrap().boolean(&second, Operation::Difference).unwrap();
    let whole_cover = Regions::circle([3 * MM, 5 * MM], 2 * MM).unwrap();
    let partial_cover = rectangle(7 * MM, 4 * MM, 4 * MM, 2 * MM);
    let filled = holed.fill_covered_holes(|_| vec![&whole_cover, &partial_cover]).unwrap().unwrap();
    assert!(filled.covers_box(whole_cover.bounds_nm().unwrap()).unwrap());
    assert!(!filled.covers_box(partial_cover.bounds_nm().unwrap()).unwrap());
    assert_eq!(filled.contains([6_500_000, 5 * MM]).unwrap(), Some(false));
    let expected = Regions::union_all(&[holed, whole_cover, partial_cover.clone()]).unwrap();
    let actual = Regions::union_all(&[filled, partial_cover]).unwrap();
    assert!(actual.boolean(&expected, Operation::Difference).unwrap().is_empty());
    assert!(expected.boolean(&actual, Operation::Difference).unwrap().is_empty());
}

#[test]
fn circular_ring_preserves_fractional_boundaries_and_fills_at_the_center() {
    use std::f64::consts::{PI, TAU};

    let center = [3 * MM, -2 * MM];
    let ring = Regions::circular_ring(center, 2_000_000., 500_000.5).unwrap();
    area_is(&ring, PI * (2.500_000_5_f64.powi(2) - 1.499_999_5_f64.powi(2)));
    assert_eq!(ring.contains(center).unwrap(), Some(false));
    assert_eq!(ring.contains([5 * MM, -2 * MM]).unwrap(), Some(true));
    let boundary = &ring.boundaries().unwrap()[0];
    assert_eq!(boundary.holes.len(), 1);
    for (edges, radius, sweep) in [(&boundary.outer, 2_500_000.5, TAU), (&boundary.holes[0], 1_499_999.5, -TAU)] {
        let mut total_sweep = 0.0;
        for edge in edges {
            let Edge::Arc { radius_nm, sweep_rad, .. } = *edge else { panic!("expected a circular boundary: {edge:?}") };
            assert!((radius_nm - radius).abs() < 1e-6);
            total_sweep += sweep_rad;
        }
        assert!((total_sweep - sweep).abs() < 1e-12);
    }

    for half_width in [2_000_000., 3_000_000.] {
        let disk = Regions::circular_ring(center, 2_000_000., half_width).unwrap();
        assert_eq!(disk.contains(center).unwrap(), Some(true));
        assert!(disk.boundaries().unwrap()[0].holes.is_empty());
        area_is(&disk, PI * ((2_000_000. + half_width) / MM as f64).powi(2));
    }
    assert!(Regions::circular_ring(center, f64::NAN, 500_000.).is_err());
    assert!(Regions::circular_ring(center, 2_000_000., 0.0).is_err());
    assert!(Regions::circular_ring([MAX_LENGTH_NM, 0], 2_000_000., 500_000.).is_err());
}

/// The circular side and round caps give the exact swept area for either traversal.
#[test]
fn circular_stroke_keeps_its_curve_and_caps() {
    use std::f64::consts::{FRAC_PI_2, PI};

    for (start, sweep) in [(0., FRAC_PI_2), (FRAC_PI_2, -FRAC_PI_2)] {
        let copper = Regions::circular_stroke([0, 0], 5. * MM as f64, start, sweep, 0.5 * MM as f64).unwrap();
        area_is(&copper, 5. * FRAC_PI_2 + PI * 0.25);
        assert_eq!(copper.contains([3 * MM, 4 * MM]).unwrap(), Some(true));
        assert_eq!(copper.contains([5 * MM, -400_000]).unwrap(), Some(true));
        assert_eq!(copper.contains([2_500_000, 2_500_000]).unwrap(), Some(false));
        let boundary = copper.boundaries().unwrap();
        assert_eq!(boundary[0].outer.len(), 4);
        assert!(boundary[0].outer.iter().all(|edge| matches!(edge, Edge::Arc { .. })));
    }
}

/// Sweeps over half a turn and expansions reaching the circle center retain material.
#[test]
fn circular_stroke_supports_long_sweeps_and_large_expansion() {
    use std::f64::consts::{FRAC_PI_2, PI};

    let copper = Regions::circular_stroke([0, 0], 5. * MM as f64, 0., 3. * FRAC_PI_2, 0.5 * MM as f64).unwrap();
    area_is(&copper, 15. * FRAC_PI_2 + PI * 0.25);
    assert_eq!(copper.contains([-5 * MM, 0]).unwrap(), Some(true));
    assert_eq!(copper.contains([3 * MM, -4 * MM]).unwrap(), Some(false));

    let wide = Regions::circular_stroke([0, 0], MM as f64, 0., FRAC_PI_2, 2. * MM as f64).unwrap();
    assert_eq!(wide.contains([0, 0]).unwrap(), Some(true));
    assert_eq!(wide.contains([2 * MM, 2 * MM]).unwrap(), Some(true));
    assert_eq!(wide.contains([-2 * MM, -2 * MM]).unwrap(), Some(false));
    assert!(Regions::circular_stroke([0, 0], MM as f64, 0., 2. * PI, MM as f64).is_err());
}

/// Payloads from the previous preparation contract must be refused before use.
#[test]
fn worker_rejects_a_stale_kernel_pin() {
    let stock = rectangle(0, 0, MM, MM);
    let bytes = stock.worker_bytes().unwrap();
    let (version, pin, regions): (u32, String, serde_json::Value) = serde_json::from_slice(&bytes).unwrap();
    assert!(include_str!("../../../../Cargo.toml").contains(&format!("rev = \"{pin}\"")));
    let stale = serde_json::to_vec(&(version, "73bdb6cdd39efc3899fb54e7217289a630a89efe", regions)).unwrap();
    assert!(Regions::from_worker_bytes(&stale).is_err());
    assert_eq!(Regions::from_worker_bytes(&bytes).unwrap(), stock);
}

/// Sum of the absolute triangle areas of a display mesh, in mm².
fn mesh_area_mm2(mesh: &DisplayMesh) -> f64 {
    mesh.triangles
        .iter()
        .map(|indices| {
            let [a, b, c] = indices.map(|i| mesh.vertices_nm[i as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.
        })
        .sum::<f64>()
        / 1e12
}

/// A silkscreen stroke and a pad land with a drill are meshed without a kernel body: every
/// triangle faces up, no vertex leaves the boundary, and no chord departs from it by more than
/// the display tolerance, so the area falls short of the exact one by at most perimeter × chord.
#[test]
fn simple_strokes_and_drilled_lands_are_triangulated_directly() {
    let chord = 500;
    let stroke = Regions::rounded_core(&[[10 * MM, 20 * MM], [10_600_000, 20_300_000]], 75_000.).unwrap();
    let land = Regions::circle([30 * MM, -4 * MM], 600_000)
        .unwrap()
        .boolean(&Regions::circle([30 * MM, -4 * MM], 300_000).unwrap(), Operation::Difference)
        .unwrap();
    for (shape, perimeter_mm) in [(&stroke, 2. * 0.670_820_393 + std::f64::consts::PI * 0.15), (&land, std::f64::consts::PI * 0.9)] {
        let mesh = display::mesh(&shape.regions, chord).expect("triangulated directly");
        assert!(!mesh.triangles.is_empty());
        let exact = shape.area().unwrap().value_nm2 / 1e12;
        let meshed = mesh_area_mm2(&mesh);
        assert!((meshed - exact).abs() <= perimeter_mm * chord as f64 / 1e6, "{meshed} against {exact}");
        for [a, b, c] in &mesh.triangles {
            let [p, q, r] = [a, b, c].map(|&i| mesh.vertices_nm[i as usize]);
            assert!((q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1]) > 0., "triangles are counter-clockwise");
        }
        assert_eq!(mesh_area_mm2(&shape.display_mesh(chord).unwrap()), meshed, "display_mesh takes the direct path");
    }
    assert_eq!(land.contains([30 * MM, -4 * MM]).unwrap(), Some(false));
    let cross = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let mesh = land.display_mesh(chord).unwrap();
    for [a, b, c] in mesh.triangles {
        let [a, b, c] = [a, b, c].map(|i| mesh.vertices_nm[i as usize]);
        let p = [30e6, -4e6];
        assert!([cross(a, b, p), cross(b, c, p), cross(c, a, p)].iter().any(|v| *v < 0.), "a display triangle covers the drill");
    }
}

/// Separate regions that touch at a point are triangulated one by one, and a hole touching its
/// own outline is welded to it at the touching point. Holes that cross cannot be proved by the
/// direct triangulation and are left to the kernel's display mesher.
#[test]
fn touching_loops_are_welded_and_crossing_loops_fall_back_to_the_kernel() {
    let square = rectangle(0, 0, 900_000, 900_000);
    let circle = Regions::circle([1_150_000, 450_000], 500_000).unwrap();
    let touching = Regions { regions: [square.regions.clone(), circle.regions.clone()].concat(), ..Regions::default() };
    let direct = display::mesh(&touching.regions, 500).expect("each region alone is simple");
    // Only the circle is approximated: it loses at most its perimeter times the chord tolerance.
    area_is_within(mesh_area_mm2(&direct), 0.81 + std::f64::consts::PI * 0.0625, std::f64::consts::PI * 0.5 * 0.000_5);

    let outline = rectangle(0, 0, 4 * MM, 4 * MM).regions[0].outer.clone();
    let hole = |centre: [i64; 2]| oriented_loop(&Regions::circle(centre, MM).unwrap().regions[0].outer, false).unwrap().unwrap();
    let mut notched = checked_assembled(vec![Region2 { outer: outline.clone(), holes: vec![hole([3_500_000, 2 * MM])] }]).unwrap();
    notched.assembled = true;
    let welded = display::mesh(&notched.regions, 500).expect("a hole touching its outline is welded");
    area_is_within(mesh_area_mm2(&welded), 16. - std::f64::consts::PI * 0.25, std::f64::consts::PI * 0.000_5);
    assert_eq!(mesh_area_mm2(&notched.display_mesh(500).unwrap()), mesh_area_mm2(&welded));

    let crossing = vec![Region2 { outer: outline, holes: vec![hole([MM, 2 * MM]), hole([1_600_000, 2 * MM])] }];
    assert!(display::mesh(&crossing, 500).is_none());
}

/// At a coarse chord, a small hole near its outline can flatten to points outside the flattened
/// outline. The direct triangulation must refuse it rather than keep the hole as a speck of
/// material, so the kernel's display mesher gets the region.
#[test]
fn a_hole_flattened_outside_its_outline_falls_back_to_the_kernel() {
    // A 1 mm circle flattens to a diamond at a 1 mm chord. The point (0.6, 0.6) mm is inside
    // the circle but outside the diamond.
    let outline = Regions::circle([0, 0], 2 * MM).unwrap().regions[0].outer.clone();
    let plain = vec![Region2 { outer: outline.clone(), holes: Vec::new() }];
    assert!(display::mesh(&plain, 1_000_000).is_some(), "the outline alone is triangulated directly");
    let hole = oriented_loop(&Regions::circle([600_000, 600_000], 100).unwrap().regions[0].outer, false).unwrap().unwrap();
    let holed = vec![Region2 { outer: outline, holes: vec![hole] }];
    assert!(display::mesh(&holed, 1_000_000).is_none());
}

fn area_is_within(value_mm2: f64, expected_mm2: f64, tolerance_mm2: f64) {
    assert!((value_mm2 - expected_mm2).abs() <= tolerance_mm2, "{value_mm2} mm², expected {expected_mm2} mm²");
}

/// Exact line-and-arc loops preserve analytic areas regardless of input winding and refuse
/// open, degenerate or zero-area inputs.
#[test]
fn line_arc_loop_preserves_exact_curves_and_validates_inputs() {
    use std::f64::consts::{FRAC_PI_2, PI};

    let r = 10.0 * MM as f64;
    // Two half-arcs in either winding produce the exact area π r².
    for sweep in [PI, -PI] {
        let circle = Regions::line_arc_loop(&[
            Edge::Arc { start_nm: [-r, 0.0], center_nm: [0.0, 0.0], radius_nm: r, sweep_rad: sweep },
            Edge::Arc { start_nm: [r, 0.0], center_nm: [0.0, 0.0], radius_nm: r, sweep_rad: sweep },
        ])
        .unwrap();
        area_is(&circle, PI * 100.0);
        assert_eq!(circle.contains([0, 0]).unwrap(), Some(true));
        assert_eq!(circle.contains([11 * MM, 0]).unwrap(), Some(false));
    }

    // A 10 x 10 mm square with a 2 mm quarter-circle corner fillet.
    let s = 10.0 * MM as f64;
    let c = 2.0 * MM as f64;
    let filleted = Regions::line_arc_loop(&[
        Edge::Line { start_nm: [0.0, 0.0] },
        Edge::Line { start_nm: [s - c, 0.0] },
        Edge::Arc { start_nm: [s - c, 0.0], center_nm: [s - c, c], radius_nm: c, sweep_rad: FRAC_PI_2 },
        Edge::Line { start_nm: [s, c] },
        Edge::Line { start_nm: [s, s] },
        Edge::Line { start_nm: [0.0, s] },
    ]);
    // Line [s-c, 0] -> [s-c, 0] is zero-length and must be refused.
    assert!(filleted.is_err());

    let filleted = Regions::line_arc_loop(&[
        Edge::Line { start_nm: [0.0, 0.0] },
        Edge::Arc { start_nm: [s - c, 0.0], center_nm: [s - c, c], radius_nm: c, sweep_rad: FRAC_PI_2 },
        Edge::Line { start_nm: [s, c] },
        Edge::Line { start_nm: [s, s] },
        Edge::Line { start_nm: [0.0, s] },
    ])
    .unwrap();
    area_is(&filleted, 100.0 - (4.0 - PI));

    // Open loop and off-circle start are refused.
    assert!(Regions::line_arc_loop(&[]).is_err());
    assert!(
        Regions::line_arc_loop(&[
            Edge::Arc { start_nm: [0.0, 0.0], center_nm: [0.0, 0.0], radius_nm: c, sweep_rad: FRAC_PI_2 },
            Edge::Line { start_nm: [c, 0.0] },
        ])
        .is_err()
    );
    assert!(
        Regions::line_arc_loop(&[
            Edge::Arc { start_nm: [-r, 0.0], center_nm: [0.0, 0.0], radius_nm: r, sweep_rad: FRAC_PI_2 },
            Edge::Line { start_nm: [r, 0.0] },
        ])
        .is_err()
    );
}
