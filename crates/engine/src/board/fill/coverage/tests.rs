use super::*;
use crate::board::fill::{Island, ZoneFill, clip, join_contacts};
use crate::{board::view::BoardTarget, schematic::Point};

const GND: Uuid = Uuid::from_u128(1);
const VCC: Uuid = Uuid::from_u128(2);
const TOP: Uuid = Uuid::from_u128(3);
const L2: Uuid = Uuid::from_u128(4);
const L3: Uuid = Uuid::from_u128(5);

/// The production fill oracle's original straight segment, with a 125 µm radius.
fn track() -> Track {
    Track {
        id: Uuid::from_u128(6),
        locked: false,
        layer: TOP,
        width_nm: 250_000,
        start: Point { x_nm: 2_725_000, y_nm: 6_000_000 },
        end: Point { x_nm: 18_275_000, y_nm: 6_000_000 },
    }
}

/// Create analytic rectangular material for the coverage controls, not a display mesh.
fn rect([x0, y0, x1, y1]: [i64; 4]) -> Regions {
    Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap()
}

/// The continuous fixture spans from 300002 to 20699998 nm in the trace band.
fn plane() -> Regions {
    rect([300_002, 300_002, 20_699_998, 11_699_998])
}

/// Form retained islands with contacts to fixture copper roots, regardless of display mesh.
fn zone(id: u128, layer: Uuid, net: Uuid, material: Regions, contacts: Vec<usize>) -> ZoneFill {
    ZoneFill {
        id: Uuid::from_u128(id),
        layer,
        net,
        islands: material.islands().map(|region| Island { region, mesh: Default::default(), contacts: contacts.clone() }).collect(),
        dropped: 0,
        removed: Vec::new(),
        clearance_nm: 200_002,
        edge_clearance_nm: 300_000,
    }
}

/// Give the existing component graph one non-zone root for each supplied via.
fn fill(zones: Vec<ZoneFill>, vias: &[Uuid]) -> Fill {
    let mut fill = Fill {
        board: BoardTarget { project: Uuid::from_u128(20), board: Uuid::from_u128(21) },
        zones,
        problems: Vec::new(),
        copper: Default::default(),
        members: (0..vias.len()).map(|index| vec![index]).collect(),
        island_components: Vec::new(),
        connectivity: Vec::new(),
    };
    fill.copper.vias.extend(vias.iter().copied().zip(0..));
    join_contacts(&[], |index| index, &mut fill, None).unwrap();
    fill
}

/// Inspect the known L2/GND projection without any authored-state assumptions in the helper.
fn check(fill: &Fill) -> Coverage {
    analyze_cancellable(fill, &track(), L2, GND, None, None).unwrap()
}

/// Inspect the known L2/GND projection with a request-local minimum edge margin.
fn check_with_margin(fill: &Fill, minimum_nm: i64) -> Coverage {
    analyze_cancellable(fill, &track(), L2, GND, Some(minimum_nm), None).unwrap()
}

/// Bounds round outwards and may gain one nanometre when converted from kernel millimetres.
fn near(actual: [f64; 4], expected: [i64; 4]) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!((actual - expected as f64).abs() <= 1., "{actual} vs {expected}");
    }
}

/// Replay the exact projected geometry from the independent four-layer oracle, including
/// wraparound continuity outside the local deficit and a genuine foreign-filled middle band.
#[test]
fn local_split_gap_is_uncovered_even_on_one_connected_plane() {
    let via_left = Uuid::from_u128(40);
    let via_right = Uuid::from_u128(41);
    let continuous = fill(vec![zone(10, L2, GND, plane(), vec![0, 1])], &[via_left, via_right]);
    let report = check(&continuous);
    assert_eq!(report.state, State::Covered);
    assert!(report.findings.is_empty());
    near(report.projected_bounds_nm, [2_600_000, 5_875_000, 18_400_000, 6_125_000]);
    assert_eq!(report.matching[0].component, IslandComponent::Copper(continuous.copper.vias[&via_left]));
    assert_eq!(continuous.copper.vias[&via_left], continuous.copper.vias[&via_right]);

    let keepout = rect([10_239_998, 4_500_000, 10_760_002, 7_500_000]);
    let wrap = clip(&plane(), &keepout, Operation::Difference).unwrap();
    assert_eq!(wrap.region_count(), 1);
    let foreign = rect([10_440_000, 4_700_000, 10_560_000, 7_300_000]);
    let split = fill(vec![zone(11, L2, VCC, foreign, vec![]), zone(10, L2, GND, wrap, vec![0, 1])], &[via_left, via_right]);
    let split_report = check(&split);
    assert_eq!(split_report.state, State::Uncovered);
    assert_eq!(split_report.matching.len(), 1);
    assert_eq!(split_report.matching[0].component, IslandComponent::Copper(split.copper.vias[&via_left]));
    assert_eq!(split.copper.vias[&via_left], split.copper.vias[&via_right]);
    let [missing, wrong, left, right] = split_report.findings.as_slice() else { panic!("{split_report:?}") };
    assert_eq!(missing.kind, FindingKind::MissingExpected);
    near(missing.bounds_nm, [10_239_998, 5_875_000, 10_760_002, 6_125_000]);
    assert_eq!(wrong.kind, FindingKind::WrongNet { net: VCC, zone: Uuid::from_u128(11) });
    near(wrong.bounds_nm, [10_440_000, 5_875_000, 10_560_000, 6_125_000]);
    let mut voids = [left, right];
    voids.sort_by(|a, b| a.bounds_nm[0].total_cmp(&b.bounds_nm[0]));
    assert!(voids.iter().all(|v| v.kind == FindingKind::NoZoneFill));
    near(voids[0].bounds_nm, [10_239_998, 5_875_000, 10_440_000, 6_125_000]);
    near(voids[1].bounds_nm, [10_560_000, 5_875_000, 10_760_002, 6_125_000]);
    assert!(!split_report.evidence_truncated);
}

/// Catch both an off-center opening and a separate opening strictly past the start endpoint.
#[test]
fn off_center_and_round_end_voids_are_visible() {
    let material = clip(&plane(), &rect([8_000_000, 6_050_000, 8_050_000, 6_070_000]), Operation::Difference).unwrap();
    let material = clip(&material, &rect([2_640_000, 5_970_000, 2_660_000, 5_990_000]), Operation::Difference).unwrap();
    let report = check(&fill(vec![zone(10, L2, GND, material, vec![])], &[]));
    assert_eq!(report.state, State::Uncovered);
    let mut missing: Vec<_> = report.findings.iter().filter(|f| f.kind == FindingKind::MissingExpected).collect();
    missing.sort_by(|a, b| a.bounds_nm[0].total_cmp(&b.bounds_nm[0]));
    assert_eq!(missing.len(), 2, "{report:?}");
    near(missing[0].bounds_nm, [2_640_000, 5_970_000, 2_660_000, 5_990_000]);
    near(missing[1].bounds_nm, [8_000_000, 6_050_000, 8_050_000, 6_070_000]);
}

/// Net and layer matches are UUID-based; no zones or a fully removed zone are negative geometry.
#[test]
fn wrong_layer_and_wrong_net_do_not_satisfy_coverage() {
    let mut removed = zone(11, L2, GND, Regions::default(), vec![]);
    removed.dropped = 1;
    let mut fill = fill(vec![zone(10, L3, GND, plane(), vec![]), removed], &[]);
    let empty = check(&fill);
    assert_eq!(empty.state, State::Uncovered);
    assert_eq!(empty.matching.len(), 0);
    assert_eq!(empty.findings.iter().map(|f| f.kind.clone()).collect::<Vec<_>>(), [FindingKind::MissingExpected, FindingKind::NoZoneFill]);
    fill.zones.push(zone(12, L2, VCC, plane(), vec![]));
    let report = check(&fill);
    assert!(report.matching.is_empty());
    assert_eq!(
        report.findings.iter().map(|f| f.kind.clone()).collect::<Vec<_>>(),
        [FindingKind::MissingExpected, FindingKind::WrongNet { net: VCC, zone: Uuid::from_u128(12) }]
    );
}

/// Overlapping floating islands share the existing graph root; disconnected islands of the
/// same net have distinct roots, even when their other zone has a copper connection.
#[test]
fn graph_components_distinguish_overlapping_floating_and_connected_groups() {
    let via = Uuid::from_u128(40);
    let left = zone(10, L2, GND, rect([1_000_000, 5_000_000, 5_000_000, 7_000_000]), vec![]);
    let left_extension = zone(11, L2, GND, rect([4_500_000, 5_000_000, 8_000_000, 7_000_000]), vec![]);
    let center = zone(12, L2, GND, rect([9_000_000, 5_000_000, 11_000_000, 7_000_000]), vec![]);
    let right = zone(13, L2, GND, rect([12_000_000, 5_000_000, 20_000_000, 7_000_000]), vec![0]);
    let fill = fill(vec![left, left_extension, center, right], &[via]);
    assert_eq!(fill.island_component(0, 0), fill.island_component(1, 0));
    assert_ne!(fill.island_component(0, 0), fill.island_component(2, 0));
    let report = check(&fill);
    assert_eq!(report.state, State::Uncovered);
    assert_eq!(
        report.matching.iter().map(|group| group.component).collect::<Vec<_>>(),
        [IslandComponent::Floating(0), IslandComponent::Floating(1), IslandComponent::Copper(fill.copper.vias[&via])]
    );
}

/// Overlapping contained rectangles cannot consume the proof budget before the whole plane,
/// even when the stable fill order puts that plane last. These overlaps have one graph root.
#[test]
fn one_covering_plane_is_not_defeated_by_redundant_islands() {
    let mut reference = fill(vec![zone(200, L2, GND, plane(), vec![])], &[]);
    let control = check(&reference);
    assert_eq!(control.state, State::Covered);
    assert!(!control.evidence_truncated);
    assert_eq!(control.matching.len(), 1);
    let root = reference.island_components[0].clone();
    for i in 0..100 {
        let x = 4_000_000 + i as i64 * 100_000;
        // Every rectangle is wholly inside the existing plane, so the completed graph assigns
        // the same root. Avoid recomputing quadratic joining merely to exercise this query.
        reference.zones.push(zone(1000 + i as u128, L2, GND, rect([x, 5_900_000, x + 200_000, 6_100_000]), vec![]));
        reference.island_components.push(root.clone());
    }
    assert_eq!(check(&reference), control);
    reference.zones.rotate_left(1);
    reference.island_components.rotate_left(1);
    assert_eq!(check(&reference), control);
}

/// A fragmented but proved deficit can lose optional components without losing its verdict.
/// Real proof exhaustion still returns no interim findings or passing geometry.
#[test]
fn output_and_proof_budget_exhaustion_are_explicit() {
    let window = |i: usize| {
        let x = i as i64 * 100_000 + 3_000_000;
        zone(100 + i as u128, L2, GND, rect([x, 5_800_000, x + 50_000, 6_200_000]), vec![])
    };
    let mut fragments = fill((0..MAX_COMPONENTS + 1).map(window).collect(), &[]);
    let solved = check(&fragments);
    assert_eq!(solved.state, State::Uncovered);
    assert!(solved.evidence_truncated);
    assert_eq!(solved.matching.len(), MAX_COMPONENTS);
    assert_eq!(solved.findings.len(), MAX_FINDINGS);
    // Irrelevant material cannot spend either stage's expected-net budget or satisfy coverage.
    fragments.zones.extend((0..100).map(|i| zone(1000 + i, L3, GND, plane(), vec![])));
    assert_eq!(check(&fragments), solved);
    let stopped = check(&fill((0..MAX_PROOF_BOOLEANS + 1).map(window).collect(), &[]));
    assert_eq!(stopped.state, State::Incomplete);
    assert!(stopped.findings.is_empty() && stopped.matching.is_empty());
    assert!(!stopped.evidence_truncated);
}

/// Missing expected material and processed wrong-net witnesses survive optional budget
/// exhaustion; a residual containing unchecked foreign material is not reported as empty copper.
#[test]
fn partial_foreign_attribution_never_labels_unchecked_material_a_void() {
    let arm = |i: usize| {
        let x = 4_000_000 + i as i64 * 100_000;
        zone(100 + i as u128, L2, VCC, rect([x, 5_800_000, x + 50_000, 6_200_000]), vec![])
    };
    let control = check(&fill(vec![arm(0)], &[]));
    assert_eq!(control.state, State::Uncovered);
    assert!(control.findings.iter().any(|row| row.kind == FindingKind::NoZoneFill));
    assert!(!control.evidence_truncated);
    let report = check(&fill((0..MAX_EVIDENCE_BOOLEANS).map(arm).collect(), &[]));
    assert_eq!(report.state, State::Uncovered);
    assert!(report.evidence_truncated);
    assert_eq!(report.findings[0], control.findings[0]);
    assert_eq!(report.findings[1], control.findings[1]);
    assert!(report.findings[1..].iter().all(|row| matches!(row.kind, FindingKind::WrongNet { .. })));
}

/// Neither a corrupt retained island nor missing completed provenance becomes a passing verdict.
#[test]
fn invalid_fill_geometry_and_missing_provenance_are_errors() {
    let mut reference = fill(vec![zone(10, L2, GND, plane(), vec![])], &[]);
    reference.island_components.clear();
    assert!(analyze_cancellable(&reference, &track(), L2, GND, None, None).unwrap_err().contains("no completed graph component"));
    let mut reference = fill(vec![zone(10, L2, GND, plane(), vec![])], &[]);
    reference.zones[0].islands[0].region = Regions::default();
    assert!(analyze_cancellable(&reference, &track(), L2, GND, None, None).unwrap_err().contains("has no bounds"));
}

/// Each visited foreign island samples cancellation before filtering, without spending the
/// expected-net proof budget. Set the flag during iteration to test the formerly skipped path.
#[test]
fn foreign_island_scan_samples_cancellation_without_spending_proof_budget() {
    let fill = fill(vec![zone(10, L2, VCC, plane(), vec![]), zone(11, L2, GND, plane(), vec![])], &[]);
    let mut islands = on_layer(&fill, L2);
    let foreign = islands.next().unwrap();
    let expected = islands.next().unwrap();
    let canceled = AtomicBool::new(false);
    let mut budget = Budget::new(MAX_PROOF_BOOLEANS, Some(&canceled));
    let (projected, report) = project(&track(), &budget, Method::ProjectedTrackCapsuleZoneFill).unwrap();
    let candidates = std::iter::repeat_n(foreign, MAX_SCANNED_ISLANDS + 1).chain(std::iter::once(expected));
    let (missing, witness) = prove(candidates, GND, &projected, report.projected_bounds_nm, &mut budget).map_err(Stop::message).unwrap();
    assert!(missing.is_empty());
    assert_eq!(witness.unwrap().zone, expected.zone);
    assert_eq!(budget.remaining_candidates, MAX_SCANNED_ISLANDS - 1);

    let mut seen = false;
    let candidates = std::iter::from_fn(|| {
        assert!(!seen, "the canceled scan must not visit a second island");
        seen = true;
        canceled.store(true, Ordering::Release);
        Some(foreign)
    });
    let err = prove(candidates, GND, &projected, report.projected_bounds_nm, &mut budget).unwrap_err();
    assert!(err.message().contains("canceled"));
    assert_eq!(budget.remaining_candidates, MAX_SCANNED_ISLANDS - 1);
}

/// A pre-canceled query and a segment outside the authored track range return no coverage result.
#[test]
fn invalid_track_and_cancellation_are_errors() {
    let fill = fill(Vec::new(), &[]);
    let canceled = AtomicBool::new(true);
    assert!(analyze_cancellable(&fill, &track(), L2, GND, None, Some(&canceled)).unwrap_err().contains("canceled"));
    let mut outside = track();
    outside.end.x_nm = crate::schematic::MAX_CENTER_NM + 1;
    assert!(analyze_cancellable(&fill, &outside, L2, GND, None, None).unwrap_err().contains("bounded ends"));
}

/// Edge margin measures from the track edge (including round caps) to the nearest outer or
/// circular void boundary, ignores same-net internal seams, and does not mask coverage gaps.
#[test]
fn edge_margin_measures_outer_and_void_boundaries_and_ignores_same_net_seams() {
    // Track is y=6_000_000, width=250_000 (radius=125_000), x in [2_725_000, 18_275_000].
    // Top edge at y = 6_000_000 + 125_000 + 100_000 = 6_225_000 gives 100 µm edge margin.
    let tight = fill(vec![zone(10, L2, GND, rect([300_002, 300_002, 20_699_998, 6_225_000]), vec![])], &[]);
    assert!(check(&tight).edge_margin.is_none());
    let below = check_with_margin(&tight, 200_000);
    assert_eq!(below.state, State::Covered);
    assert_eq!(
        below.edge_margin,
        Some(EdgeMargin::BelowMinimum {
            minimum_nm: 200_000,
            measured_nm: 100_000,
            centerline_offset_nm: 0,
            centerline_point: Point { x_nm: 2_725_000, y_nm: 6_000_000 },
            boundary_point: Point { x_nm: 2_725_000, y_nm: 6_225_000 },
        })
    );
    assert_eq!(below.findings.len(), 1);
    assert!(matches!(below.findings[0].kind, FindingKind::InsufficientEdgeMargin { measured_nm: 100_000, minimum_nm: 200_000, .. }));
    let exact = check_with_margin(&tight, 100_000);
    assert_eq!(exact.edge_margin, Some(EdgeMargin::Pass { minimum_nm: 100_000 }));
    assert!(exact.findings.is_empty());
    assert_eq!(check_with_margin(&tight, 0).edge_margin, Some(EdgeMargin::Pass { minimum_nm: 0 }));

    // Circular void 500 µm above centerline with diameter 550 µm (radius 275 µm) leaves 225 µm
    // to centerline => 100 µm edge margin from the 125 µm track radius at x = 10_000_000.
    let hole = Regions::circle([10_000_000, 6_500_000], 550_000).unwrap();
    let holed = clip(&plane(), &hole, Operation::Difference).unwrap();
    let void_report = check_with_margin(&fill(vec![zone(10, L2, GND, holed, vec![])], &[]), 200_000);
    assert_eq!(void_report.state, State::Covered);
    let Some(EdgeMargin::BelowMinimum { measured_nm, centerline_offset_nm, centerline_point, boundary_point, .. }) = void_report.edge_margin else {
        panic!("expected circular-void edge margin finding: {void_report:?}");
    };
    assert_eq!(measured_nm, 100_000);
    assert_eq!(centerline_offset_nm, 7_275_000);
    assert_eq!(centerline_point, Point { x_nm: 10_000_000, y_nm: 6_000_000 });
    assert_eq!(boundary_point, Point { x_nm: 10_000_000, y_nm: 6_225_000 });

    // Touching same-net zones unite before boundary inspection so the internal seam vanishes.
    let left = zone(10, L2, GND, rect([300_002, 300_002, 10_000_000, 11_699_998]), vec![]);
    let right = zone(11, L2, GND, rect([10_000_000, 300_002, 20_699_998, 11_699_998]), vec![]);
    let joined = check_with_margin(&fill(vec![left, right], &[]), 200_000);
    assert_eq!(joined.state, State::Covered);
    assert_eq!(joined.edge_margin, Some(EdgeMargin::Pass { minimum_nm: 200_000 }));
    assert!(joined.findings.is_empty());

    // A genuine coverage gap reports CoverageGap rather than a misleading clean margin.
    let gap_left = zone(10, L2, GND, rect([300_002, 300_002, 9_500_000, 11_699_998]), vec![]);
    let gap_right = zone(11, L2, GND, rect([10_500_000, 300_002, 20_699_998, 11_699_998]), vec![]);
    let gapped = check_with_margin(&fill(vec![gap_left, gap_right], &[]), 200_000);
    assert_eq!(gapped.state, State::Uncovered);
    assert_eq!(gapped.edge_margin, Some(EdgeMargin::CoverageGap { minimum_nm: 200_000 }));
    assert!(gapped.findings.iter().all(|f| !matches!(f.kind, FindingKind::InsufficientEdgeMargin { .. })));

    // A zone-free layer also reports CoverageGap when a minimum margin is requested.
    let no_zones = analyze_no_authored_zones(&track(), Some(200_000), &AtomicBool::new(false)).unwrap();
    assert_eq!(no_zones.state, State::Uncovered);
    assert_eq!(no_zones.edge_margin, Some(EdgeMargin::CoverageGap { minimum_nm: 200_000 }));
}

/// Reaching the local island union limit keeps the proved coverage verdict and marks only
/// `edge_margin` incomplete instead of silently returning a partial boundary distance.
#[test]
fn edge_margin_union_limit_reports_incomplete_without_losing_coverage() {
    let strip = |i: usize| {
        let x0 = 2_500_000 + i as i64 * 450_000;
        zone(100 + i as u128, L2, GND, rect([x0, 5_500_000, x0 + 500_000, 6_500_000]), vec![])
    };
    // 36 overlapping 500 µm strips span [2_500_000, 18_750_000], covering the track while
    // exceeding MAX_EDGE_MARGIN_ISLANDS (32) with no single strip enclosing the search box.
    let report = check_with_margin(&fill((0..MAX_EDGE_MARGIN_ISLANDS + 4).map(strip).collect(), &[]), 200_000);
    assert_eq!(report.state, State::Covered);
    assert!(matches!(report.edge_margin, Some(EdgeMargin::Incomplete { minimum_nm: 200_000, .. })));
    assert!(report.findings.is_empty());
}

/// The boundary scan sees only copper inside the search window: a plane's far voids spend no
/// edge budget, and the window's cut sides lie at least the minimum away so they only pass.
#[test]
fn edge_margin_window_drops_far_voids_and_cut_sides_only_pass() {
    // Forty far antipad-like voids give the plane at least 44 boundary edges, none near the track.
    let voids: Vec<_> =
        (0..40).map(|i| Regions::circle([1_000_000 + (i % 20) * 950_000, 9_500_000 + (i / 20) * 1_300_000], 600_000).unwrap()).collect();
    let holed = clip(&plane(), &Regions::union_all(&voids).unwrap(), Operation::Difference).unwrap();
    let report = check_with_margin(&fill(vec![zone(10, L2, GND, holed.clone(), vec![])], &[]), 200_000);
    assert_eq!(report.state, State::Covered);
    assert_eq!(report.edge_margin, Some(EdgeMargin::Pass { minimum_nm: 200_000 }));
    assert!(report.findings.is_empty());

    let [x0, y0, x1, y1] = report.projected_bounds_nm;
    let search = [x0 - 200_000., y0 - 200_000., x1 + 200_000., y1 + 200_000.];
    let (start, end) = ([2_725_000, 6_000_000], [18_275_000, 6_000_000]);
    assert_eq!(holed.boundary_distance_to_segment_nm(start, end, 32).unwrap(), SegmentBoundaryDistance::ExceededEdgeLimit);
    let window = local_window_box(search).unwrap();
    let mut budget = Budget::new(MAX_EDGE_MARGIN_BOOLEANS, None);
    let windowed = local_window(&holed, &window, &mut budget).map_err(Stop::message).unwrap();
    assert_eq!(budget.remaining_booleans, MAX_EDGE_MARGIN_BOOLEANS - 1);
    let SegmentBoundaryDistance::Measured(side) = windowed.boundary_distance_to_segment_nm(start, end, 32).unwrap() else {
        panic!("the clipped window should keep only its own sides");
    };
    assert!(side.distance_nm >= 125_000. + 200_000., "{side:?}");
}

/// Edge-margin findings report every connected deficit piece of the widened track capsule,
/// spanning a whole long stretch along an edge and reporting each separate site independently.
#[test]
fn edge_margin_findings_cover_long_stretch_and_multiple_separate_sites() {
    // Long stretch: top edge at y = 6_225_000 is 100 µm from the track edge along the entire
    // 15.55 mm straight span (plus round cap chords out to +/- sqrt(325_000^2 - 225_000^2) ~= 234_521 nm).
    let tight = fill(vec![zone(10, L2, GND, rect([300_002, 300_002, 20_699_998, 6_225_000]), vec![])], &[]);
    let long = check_with_margin(&tight, 200_000);
    assert_eq!(long.state, State::Covered);
    assert_eq!(long.findings.len(), 1, "{long:?}");
    assert!(matches!(long.findings[0].kind, FindingKind::InsufficientEdgeMargin { measured_nm: 100_000, minimum_nm: 200_000, .. }));
    near(long.findings[0].bounds_nm, [2_490_479, 6_225_000, 18_509_521, 6_325_000]);

    // Two separate sites: one circular void above the track (100 µm margin, nearest witness)
    // and a second circular void below the track (140 µm margin, still below 200 µm).
    let upper_void = Regions::circle([6_000_000, 6_500_000], 550_000).unwrap();
    let lower_void = Regions::circle([14_000_000, 5_460_000], 550_000).unwrap();
    let two_voids = clip(&clip(&plane(), &upper_void, Operation::Difference).unwrap(), &lower_void, Operation::Difference).unwrap();
    let report = check_with_margin(&fill(vec![zone(10, L2, GND, two_voids, vec![])], &[]), 200_000);
    assert_eq!(report.state, State::Covered);
    let Some(EdgeMargin::BelowMinimum { measured_nm: 100_000, centerline_point, boundary_point, .. }) = report.edge_margin else {
        panic!("expected nearest witness from upper void: {report:?}");
    };
    assert_eq!(centerline_point, Point { x_nm: 6_000_000, y_nm: 6_000_000 });
    assert_eq!(boundary_point, Point { x_nm: 6_000_000, y_nm: 6_225_000 });
    let mut findings = report.findings.clone();
    findings.sort_by(|a, b| a.bounds_nm[0].total_cmp(&b.bounds_nm[0]));
    assert_eq!(findings.len(), 2, "{report:?}");
    assert_eq!(
        findings[0].kind,
        FindingKind::InsufficientEdgeMargin {
            measured_nm: 100_000,
            minimum_nm: 200_000,
            centerline_offset_nm: 3_275_000,
            centerline_point: Point { x_nm: 6_000_000, y_nm: 6_000_000 },
            boundary_point: Point { x_nm: 6_000_000, y_nm: 6_225_000 },
        }
    );
    assert_eq!(
        findings[1].kind,
        FindingKind::InsufficientEdgeMargin {
            measured_nm: 140_000,
            minimum_nm: 200_000,
            centerline_offset_nm: 11_275_000,
            centerline_point: Point { x_nm: 14_000_000, y_nm: 6_000_000 },
            boundary_point: Point { x_nm: 14_000_000, y_nm: 5_735_000 },
        }
    );
    assert!(findings[0].bounds_nm[0] < 6_000_000. && findings[0].bounds_nm[2] > 6_000_000., "{:?}", findings[0]);
    assert!(findings[0].bounds_nm[1] >= 6_224_999. && findings[0].bounds_nm[3] <= 6_325_001., "{:?}", findings[0]);
    assert!(findings[1].bounds_nm[0] < 14_000_000. && findings[1].bounds_nm[2] > 14_000_000., "{:?}", findings[1]);
    assert!(findings[1].bounds_nm[1] >= 5_674_999. && findings[1].bounds_nm[3] <= 5_735_001., "{:?}", findings[1]);
    assert!(findings[0].bounds_nm[2] < findings[1].bounds_nm[0]);
}

/// Comparing the unrounded margin prevents sub-0.5 nm deficits (such as an odd track width
/// against a whole-nm copper edge) from rounding up into a false pass.
#[test]
fn edge_margin_odd_track_width_does_not_round_sub_half_nm_deficit_to_pass() {
    let mut odd = track();
    odd.width_nm = 250_001; // radius = 125_000.5 nm
    // Edge at y = 6_225_000 gives true margin 225_000 - 125_000.5 = 99_999.5 nm.
    let tight = fill(vec![zone(10, L2, GND, rect([300_002, 300_002, 20_699_998, 6_225_000]), vec![])], &[]);
    let below = analyze_cancellable(&tight, &odd, L2, GND, Some(100_000), None).unwrap();
    assert_eq!(below.state, State::Covered);
    assert!(
        matches!(below.edge_margin, Some(EdgeMargin::BelowMinimum { minimum_nm: 100_000, measured_nm: 99_999, .. })),
        "expected sub-0.5 nm deficit to report BelowMinimum: {below:?}"
    );
    assert_eq!(below.findings.len(), 1, "{below:?}");
    assert!(matches!(below.findings[0].kind, FindingKind::InsufficientEdgeMargin { measured_nm: 99_999, minimum_nm: 100_000, .. }));

    let pass = analyze_cancellable(&tight, &odd, L2, GND, Some(99_999), None).unwrap();
    assert_eq!(pass.edge_margin, Some(EdgeMargin::Pass { minimum_nm: 99_999 }));
    assert!(pass.findings.is_empty());
}

/// Build an `n`-sided regular polygon centered at `center` with `radius` in nanometres.
fn regular_polygon(center: [i64; 2], radius: f64, sides: usize) -> Regions {
    let points: Vec<_> = (0..sides)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / sides as f64;
            [center[0] + (angle.cos() * radius).round() as i64, center[1] + (angle.sin() * radius).round() as i64]
        })
        .collect();
    Regions::polygon(&points).unwrap()
}

/// Clipping each candidate island to the local window before uniting keeps a large plane
/// (>8,192 segments) plus a second nearby same-net island within profile limits; a true
/// size-limit refusal inside the window reports `Incomplete`, never `Unavailable`.
#[test]
fn edge_margin_clips_large_plane_before_union_and_maps_size_limit_to_incomplete() {
    // 100 non-overlapping 100-sided holes in the upper half of the left plane give 10,004
    // boundary segments (> profile::MAX_SEGMENTS = 8,192) on one valid assembled fill island.
    let holes: Vec<_> = (0..100)
        .map(|i| {
            let cx = 1_000_000 + (i % 10) as i64 * 800_000;
            let cy = 8_000_000 + (i / 10) as i64 * 320_000;
            regular_polygon([cx, cy], 100_000., 100)
        })
        .collect();
    let left_stock = rect([300_002, 300_002, 10_000_000, 11_699_998]);
    let large_left = left_stock.subtract_independent_enclosed(&holes).unwrap().unwrap();
    let right_island = rect([10_000_000, 300_002, 20_699_998, 11_699_998]);
    let board_fill = fill(vec![zone(10, L2, GND, large_left, vec![]), zone(11, L2, GND, right_island, vec![])], &[]);

    // With a 200 µm window (y in ~[5.675, 6.325] mm), all 100 far holes drop out before union.
    let pass = check_with_margin(&board_fill, 200_000);
    assert_eq!(pass.state, State::Covered);
    assert_eq!(pass.edge_margin, Some(EdgeMargin::Pass { minimum_nm: 200_000 }));
    assert!(pass.findings.is_empty());

    // With a 5.5 mm margin, the window encloses all 100 holes (>8,192 segments inside the window),
    // which hits the profile segment limit and must report Incomplete rather than Unavailable.
    let limited = check_with_margin(&board_fill, 5_500_000);
    assert_eq!(limited.state, State::Covered);
    assert!(
        matches!(limited.edge_margin, Some(EdgeMargin::Incomplete { minimum_nm: 5_500_000, .. })),
        "expected size-limit refusal to map to Incomplete: {limited:?}"
    );
}

/// Edge-margin window clipping and pairwise uniting spend the stage's Boolean budget and
/// sample cancellation before each Boolean operation.
#[test]
fn edge_margin_window_and_union_charge_boolean_budget_and_sample_cancellation() {
    let parts: Vec<_> = (0..4)
        .map(|i| {
            let x0 = 2_500_000 + i * 4_000_000;
            rect([x0, 5_500_000, x0 + 4_500_000, 6_500_000])
        })
        .collect();
    let mut budget = Budget::new(3, None);
    let united = unite_regions(parts.clone(), &mut budget).map_err(Stop::message).unwrap().unwrap();
    assert_eq!(budget.remaining_booleans, 0);
    assert!(!united.is_empty());

    let mut short = Budget::new(2, None);
    assert!(matches!(unite_regions(parts.clone(), &mut short), Err(Stop::WorkLimit)));

    let canceled = AtomicBool::new(true);
    let mut canceled_budget = Budget::new(10, Some(&canceled));
    assert!(matches!(unite_regions(parts, &mut canceled_budget), Err(Stop::Canceled)));

    let window = local_window_box([2_500_000., 5_500_000., 6_500_000., 6_500_000.]).unwrap();
    let mut zero = Budget::new(0, None);
    assert!(matches!(local_window(&plane(), &window, &mut zero), Err(Stop::WorkLimit)));
    assert!(matches!(local_window(&plane(), &window, &mut canceled_budget), Err(Stop::Canceled)));
}

/// If emitting per-region edge-margin findings fails partway, partial findings and
/// truncation flags are rolled back so the report never mixes partial findings with an
/// `Incomplete` or `Unavailable` edge-margin status.
#[test]
fn edge_margin_findings_roll_back_atomically_on_midway_failure() {
    let t = track();
    let start = [t.start.x_nm, t.start.y_nm];
    let end = [t.end.x_nm, t.end.y_nm];
    let radius_nm = t.width_nm as f64 / 2.;
    let minimum_nm = 200_000;
    let upper_void = Regions::circle([6_000_000, 6_500_000], 550_000).unwrap();
    let lower_void = Regions::circle([14_000_000, 5_460_000], 550_000).unwrap();
    let copper = clip(&clip(&plane(), &upper_void, Operation::Difference).unwrap(), &lower_void, Operation::Difference).unwrap();
    let widened = widened_track_capsule(&t, minimum_nm).unwrap();
    let deficit = clip(&widened, &copper, Operation::Difference).unwrap();
    assert_eq!(deficit.region_count(), 2);

    let first_island = deficit.islands().next().unwrap();
    let SegmentBoundaryDistance::Measured(first_site) =
        first_island.boundary_distance_to_segment_nm(start, end, MAX_EDGE_MARGIN_BOUNDARY_EDGES).unwrap()
    else {
        panic!("expected measured first deficit island");
    };
    let SegmentBoundaryDistance::Measured(witness) = copper.boundary_distance_to_segment_nm(start, end, MAX_EDGE_MARGIN_BOUNDARY_EDGES).unwrap()
    else {
        panic!("expected measured row witness");
    };
    let row_fields = below_minimum_fields(witness, radius_nm, minimum_nm).unwrap();
    let query = EdgeMarginSiteQuery { start, end, radius_nm, minimum_nm, witness, row_fields };
    let budget = Budget::new(MAX_EDGE_MARGIN_BOOLEANS, None);
    let (_, mut report) = project(&t, &budget, Method::ProjectedTrackCapsuleZoneFill).unwrap();
    report.state = State::Covered;

    // Allow enough edges for island 1 to push a finding, then exhaust on island 2.
    let result = append_edge_margin_findings(&mut report, &budget, &deficit, &query, first_site.edges_scanned + 1);
    assert!(matches!(result, Err(Stop::SizeLimit(_))));
    assert!(report.findings.is_empty(), "partial findings must be rolled back: {:?}", report.findings);
    assert!(!report.evidence_truncated);
}

/// Foreign-net islands visited during the edge-margin scan are bounded by
/// `MAX_EDGE_MARGIN_VISITED_ISLANDS` so adversarial layers report `Incomplete` in bounded time.
#[test]
fn edge_margin_foreign_island_scan_is_bounded() {
    let board_fill = fill(vec![zone(10, L2, VCC, plane(), vec![]), zone(11, L2, GND, plane(), vec![])], &[]);
    let mut islands = on_layer(&board_fill, L2);
    let foreign = islands.next().unwrap();
    let expected = islands.next().unwrap();
    let t = track();
    let budget = Budget::new(MAX_EDGE_MARGIN_BOOLEANS, None);
    let (_, mut report) = project(&t, &budget, Method::ProjectedTrackCapsuleZoneFill).unwrap();
    report.state = State::Covered;

    let within = std::iter::repeat_n(foreign, MAX_EDGE_MARGIN_VISITED_ISLANDS - 1).chain(std::iter::once(expected));
    let pass = edge_margin_evidence(within, GND, &t, 200_000, &mut report, None).unwrap();
    assert_eq!(pass, EdgeMargin::Pass { minimum_nm: 200_000 });

    let exceeded = std::iter::repeat_n(foreign, MAX_EDGE_MARGIN_VISITED_ISLANDS).chain(std::iter::once(expected));
    let incomplete = edge_margin_evidence(exceeded, GND, &t, 200_000, &mut report, None).unwrap();
    assert!(matches!(incomplete, EdgeMargin::Incomplete { minimum_nm: 200_000, .. }), "{incomplete:?}");
}
