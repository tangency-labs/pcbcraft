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

/// Subtracting translated coordinates in millimetres can round to either side of the radius.
#[test]
fn last_ray_contact_keeps_translated_arc_tangencies() {
    let disk = Regions::circle([200_000, 400_000], 200_000).unwrap();
    let origin = [0.0, 300_000.0];
    let right = [1, 0];
    let contact = |land: &Regions, start| land.last_ray_contact_nm(start, right).unwrap().unwrap();
    assert!((contact(&disk, origin) - 200_000.0).abs() < 1e-6);
    assert!((contact(&disk, [0.0, 500_000.0]) - 200_000.0).abs() < 1e-6);
    assert_eq!(disk.last_ray_contact_nm([0.0, 299_999.0], right).unwrap(), None);
    let earlier = Regions::circle([0, 300_000], 100_000).unwrap();
    let compound = Regions::union_all(&[earlier, disk]).unwrap();
    assert!((contact(&compound, origin) - 200_000.0).abs() < 1e-6);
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

/// The closest boundary points span exactly the measured gap, lie on their own boundaries and
/// swap with the arguments, for straight, chamfered and circular edges inside and outside.
#[test]
fn nearest_boundary_points_span_the_material_gap() {
    let chamfered = Regions::chamfered_rectangle([4 * MM, 2 * MM], 0, 250_000, [true; 4]).unwrap();
    let ring = Regions::circular_ring([0, 0], 5_500_000.0, 500_000.0).unwrap();
    let stroke = Regions::circular_stroke([0, 0], 3_000_000.0, 0.0, 1.5, 100_000.0).unwrap();
    let cases = [
        (chamfered.clone(), Regions::circle([2_350_000, 0], 600_000).unwrap(), Some([[2_000_000.0, 0.0], [2_050_000.0, 0.0]])),
        (chamfered, Regions::circle([2_100_000, 1_100_000], 600_000).unwrap(), None),
        (ring.clone(), Regions::circle([4 * MM, 0], MM).unwrap(), Some([[5_000_000.0, 0.0], [4_500_000.0, 0.0]])),
        (ring, rectangle(-200_000, -100_000, 400_000, 4_100_000), None),
        (stroke.clone(), Regions::circle([3_450_000, 0], 600_000).unwrap(), Some([[3_100_000.0, 0.0], [3_150_000.0, 0.0]])),
        (stroke, Regions::circle([MM, MM], 600_000).unwrap(), None),
        (rectangle(0, 0, 200, 100), rectangle(50, 102, 200, 100), None),
    ];
    for (index, (a, b, expected)) in cases.into_iter().enumerate() {
        let gap = a.material_gap_nm(&b).unwrap().unwrap();
        assert!(gap > 0.0, "case {index} is separated");
        for (first, second, flipped) in [(&a, &b, false), (&b, &a, true)] {
            let [p, q] = first.nearest_boundary_points_nm(second).unwrap().unwrap();
            assert!(((q[0] - p[0]).hypot(q[1] - p[1]) - gap).abs() < 1e-3, "case {index}");
            assert!(first.signed_point_margin_nm(p).unwrap().unwrap().abs() < 1e-3, "case {index}");
            assert!(second.signed_point_margin_nm(q).unwrap().unwrap().abs() < 1e-3, "case {index}");
            if let Some(expected) = expected {
                let found = if flipped { [q, p] } else { [p, q] };
                for (found, expected) in found.into_iter().flatten().zip(expected.into_iter().flatten()) {
                    assert!((found - expected).abs() < 1e-3, "case {index}: {found} is not {expected}");
                }
            }
        }
    }
}

/// Material that meets, and an empty set, have no pair of separated boundary points.
#[test]
fn nearest_boundary_points_need_separated_material() {
    let stock = rectangle(0, 0, 10 * MM, 10 * MM);
    for other in [Regions::circle([5 * MM, 5 * MM], MM).unwrap(), Regions::circle([-500_000, 5 * MM], MM).unwrap(), Regions::default()] {
        assert_eq!(stock.nearest_boundary_points_nm(&other).unwrap(), None);
        assert_eq!(other.nearest_boundary_points_nm(&stock).unwrap(), None);
    }
}
