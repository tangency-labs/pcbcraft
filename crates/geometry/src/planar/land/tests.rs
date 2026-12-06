use super::*;
use crate::planar::Edge;

fn boundary_point(edge: Edge) -> [f64; 2] {
    match edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    }
}

fn assert_point(actual: [f64; 2], expected: [f64; 2]) {
    assert!(actual.into_iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-8), "expected {expected:?}, got {actual:?}");
}

#[test]
fn mixed_corners_keep_the_short_side_ratios_and_fractional_vertices() {
    let size = [4_000_001, 2_000_003];
    let land = Regions::chamfered_rectangle(size, 250_000, 100_000, [true, false, true, false]).unwrap();
    let boundary = land.boundaries().unwrap().remove(0);
    assert!(boundary.holes.is_empty());
    assert_eq!(boundary.outer.len(), 8);

    let (x, y) = (2_000_000.5, 1_000_001.5);
    let radius = 500_000.75;
    let cut = 200_000.3;
    assert_point(boundary_point(boundary.outer[0]), [-x, -y + cut]);
    assert_point(boundary_point(boundary.outer[1]), [-x + cut, -y]);
    assert_point(boundary_point(boundary.outer[4]), [x, y - cut]);
    assert_point(boundary_point(boundary.outer[5]), [x - cut, y]);
    for (index, expected) in [(2, [x - radius, -y + radius]), (6, [-x + radius, y - radius])] {
        let Edge::Arc { center_nm, radius_nm, sweep_rad, .. } = boundary.outer[index] else { panic!("expected quarter arc") };
        assert_point(center_nm, expected);
        assert!((radius_nm - radius).abs() < 1e-8);
        assert_eq!(sweep_rad, FRAC_PI_2);
    }

    let expected_area = size[0] as f64 * size[1] as f64 - cut * cut - 2.0 * radius * radius * (1.0 - PI / 4.0);
    assert!((land.area().unwrap().value_nm2 - expected_area).abs() < 0.01);
}

#[test]
fn corner_extent_caps_rounding_and_rejects_crossed_edges() {
    let flags = [true, false, false, true];
    let at_half = Regions::chamfered_rectangle([4_000_000, 2_000_000], 500_000, 250_000, flags).unwrap();
    let above_half = Regions::chamfered_rectangle([4_000_000, 2_000_000], 600_000, 250_000, flags).unwrap();
    assert_eq!(at_half, above_half);
    assert!(Regions::chamfered_rectangle([4_000_000, 2_000_000], 500_000, 600_000, flags).is_err());
    assert!(Regions::chamfered_rectangle([4_000_000, 2_000_000], 0, 1_000_001, flags).is_err());
}

#[test]
fn trapezoid_preserves_odd_sizes_and_signed_deltas_before_output_rounding() {
    let trapezoid = Regions::trapezoid([4_000_001, 2_000_003], [1_000_002, -500_003]).unwrap();
    let boundary = trapezoid.boundaries().unwrap().remove(0);
    assert_eq!(boundary.outer.len(), 4);
    for (edge, expected) in boundary.outer.into_iter().zip([
        [-2_250_002.0, -1_500_002.5],
        [2_250_002.0, -500_000.5],
        [1_749_999.0, 500_000.5],
        [-1_749_999.0, 1_500_002.5],
    ]) {
        assert!(matches!(edge, Edge::Line { .. }));
        assert_point(boundary_point(edge), expected);
    }
    assert_eq!(trapezoid.contains([0, 0]).unwrap(), Some(true));
}

#[test]
fn trapezoid_accepts_a_triangular_limit_but_refuses_folded_corners() {
    let triangle = Regions::trapezoid([4_000_000, 2_000_000], [2_000_000, 0]).unwrap();
    assert_eq!(triangle.boundaries().unwrap()[0].outer.len(), 3);
    assert!(Regions::trapezoid([4_000_000, 2_000_000], [2_000_001, 0]).is_err());
    assert!(Regions::trapezoid([4_000_000, 2_000_000], [1_500_000, 2_500_000]).is_err());
    assert!(Regions::trapezoid([4_000_000, 2_000_000], [i64::MIN, 0]).is_err());
}
