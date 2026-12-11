use super::*;
const MM: i64 = 1_000_000;

fn rectangle(x: i64, y: i64, w: i64, h: i64) -> Regions {
    Regions::polygon(&[[x, y], [x + w, y], [x + w, y + h], [x, y + h]]).unwrap()
}

fn assert_gap(a: &Regions, b: &Regions, expected: f64) {
    for (a, b) in [(a, b), (b, a)] {
        let gap = a.material_gap_nm(b).unwrap().unwrap();
        assert!((gap - expected).abs() < 1e-6, "expected {expected} nm, got {gap} nm");
        if expected == 0.0 {
            assert_eq!(gap, 0.0);
        }
    }
}

/// A gap query compares the implicit closing edge as well as explicitly stored segments.
#[test]
fn boundary_count_includes_the_join_used_by_the_gap_query() {
    let mut stock = rectangle(0, 0, 4 * MM, 4 * MM);
    stock.regions[0].outer.segs.pop().unwrap();
    assert_eq!(stock.regions[0].outer.segs.len(), 3);
    assert_eq!(stock.boundary_edge_count().unwrap(), 4);
    assert_gap(&stock, &Regions::circle([-2 * MM, 2 * MM], 2 * MM).unwrap(), MM as f64);
}

#[test]
fn circular_boundaries_measure_through_holes_and_touch_at_oblique_angles() {
    let ring = Regions::circular_ring([0, 0], 5_500_000.0, 500_000.0).unwrap();
    let nested = Regions::circular_ring([0, 0], 2_500_000.0, 500_000.25).unwrap();
    assert_gap(&ring, &nested, 1_999_999.75);
    assert_gap(&ring, &Regions::circle([3 * MM, 0], 4 * MM).unwrap(), 0.0);
    assert_gap(&ring, &Regions::circle([4_200_000, 5_600_000], 2 * MM).unwrap(), 0.0);
    assert_gap(&ring, &Regions::circle([4_200_003, 5_600_004], 2 * MM).unwrap(), 5.0);
}

#[test]
fn material_overlap_detects_containment_crossing_and_tangency() {
    let stock = rectangle(0, 0, 10 * MM, 10 * MM);
    for (center, expected) in [([5 * MM, 5 * MM], 0.0), ([0, 5 * MM], 0.0), ([-500_000, 5 * MM], 0.0), ([-500_002, 5 * MM], 2.0)] {
        assert_gap(&stock, &Regions::circle(center, MM).unwrap(), expected);
    }
    assert_gap(&stock, &rectangle(4 * MM, -MM, 2 * MM, 12 * MM), 0.0);
    assert_eq!(stock.material_gap_nm(&Regions::default()).unwrap(), None);
}

#[test]
fn short_parallel_lines_keep_positive_gap() {
    assert_gap(&rectangle(0, 0, 200, 100), &rectangle(50, 102, 200, 100), 2.0);
    let base = pcbcraft_units::MAX_LENGTH_NM - MM;
    let local = rectangle(0, 0, 200, 100);
    let lower = local.transform_profile([base, base], 0, false).unwrap();
    let upper = local.transform_profile([base + 50, base + 102], 0, false).unwrap();
    let gap = lower.material_gap_nm(&upper).unwrap().unwrap();
    assert!((gap - 2.0).abs() < 0.0002, "got {gap} nm");
}

#[test]
fn point_margins_keep_the_sign_on_both_sides_of_the_annulus() {
    let ring = Regions::circular_ring([0, 0], 2_000_000.0, 500_000.5).unwrap();
    for (x, expected) in [(0.0, 1_499_999.5), (1_499_999.5, 0.0), (2_000_000.0, -500_000.5), (2_500_000.75, 0.25)] {
        let margin = ring.signed_point_margin_nm([x, 0.0]).unwrap().unwrap();
        assert!((margin - expected).abs() < 1e-6, "expected {expected} nm, got {margin} nm");
    }
}

#[test]
fn segment_gap_and_penetration_distinguish_tangency_and_boundary_runs() {
    let ring = Regions::circular_ring([0, 0], 2_000_000.0, 500_000.0).unwrap();
    for (a, b, gap, penetrates) in [
        ([-500_000.0, 0.0], [500_000.0, 0.0], 1_000_000.0, false),
        ([-3_000_000.0, 2_500_000.0], [3_000_000.0, 2_500_000.0], 0.0, false),
        ([-3_000_000.0, 0.0], [3_000_000.0, 0.0], 0.0, true),
        ([1_500_000.0, 0.0], [2_000_000.0, 0.0], 0.0, true),
        ([2_000_000.0, 0.0], [2_000_000.0, 0.0], 0.0, false),
    ] {
        let measured = ring.segment_gap_nm(a, b).unwrap().unwrap();
        assert!((gap - measured).abs() < 1e-6, "expected {gap} nm, got {measured} nm");
        assert_eq!(ring.segment_penetrates(a, b).unwrap(), penetrates, "{a:?} to {b:?}");
    }
    let stock = rectangle(0, 0, MM, MM);
    let across_edge = ([-500_000.0, 0.0], [1_500_000.0, 0.0]);
    assert_eq!(stock.segment_gap_nm(across_edge.0, across_edge.1).unwrap(), Some(0.0));
    assert!(!stock.segment_penetrates(across_edge.0, across_edge.1).unwrap());
}
