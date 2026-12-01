use super::*;

/// Relative tolerance for the hand-derived expected values. It covers the
/// rounding of a manual derivation while still catching a wrong constant
/// or exponent, which shifts results far more than half a percent.
const TOLERANCE: f64 = 0.005;

/// Compare a calculated capacity with a value derived by hand from the
/// published relationship, using nanometre-to-mil conversion of
/// 1 mil = 25 400 nm.
fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= expected.abs() * TOLERANCE
}

/// A 0.5 mm wide, 35 µm thick outer trace at a 10 K rise carries about
/// 1.447 A: area ≈ 27.125 mil², 10^0.44 ≈ 2.7542, 27.125^0.725 ≈ 10.945.
#[test]
fn outer_half_millimetre_one_ounce_at_ten_kelvin() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Outer);
    assert!(close(capacity, 1.4470), "capacity was {capacity}");
}

/// Inner copper uses the halved constant, so the same cross-section
/// carries half the current.
#[test]
fn inner_layer_halves_capacity() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Inner);
    assert!(close(capacity, 0.7235), "capacity was {capacity}");
}

/// The same 27.125 mil² area from a 0.25 mm wide, 70 µm thick trace at a
/// 20 K rise carries about 1.963 A: 20^0.44 ≈ 3.7364.
#[test]
fn doubled_rise_raises_capacity() {
    let capacity = ipc2221_capacity_a(250_000, 70_000, 20., CopperClass::Outer);
    assert!(close(capacity, 1.9628), "capacity was {capacity}");
}

/// A 1 mm wide, 35 µm thick outer trace at a 10 K rise carries about
/// 2.392 A: doubling the width doubles the area but scales capacity by
/// 2^0.725 ≈ 1.653, not by two.
#[test]
fn doubled_width_scales_sublinearly() {
    let capacity = ipc2221_capacity_a(1_000_000, 35_000, 10., CopperClass::Outer);
    assert!(close(capacity, 2.3915), "capacity was {capacity}");
}

/// A request exactly equal to the calculated capacity stays within it.
#[test]
fn request_at_capacity_is_within() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Outer);
    let evaluation = evaluate(500_000, Some(35_000), 10., CopperClass::Outer, capacity);
    assert_eq!(evaluation.status, SegmentStatus::Within);
    assert_eq!(evaluation.thickness_nm, Some(35_000));
    let reported = evaluation.capacity_a.unwrap();
    assert!(close(reported, capacity));
}

/// A request above the calculated capacity is exceeded, and the reported
/// capacity names the value it was exceeded by.
#[test]
fn request_above_capacity_is_exceeded() {
    let evaluation = evaluate(500_000, Some(35_000), 10., CopperClass::Outer, 2.0);
    assert_eq!(evaluation.status, SegmentStatus::Exceeded);
    assert!(close(evaluation.capacity_a.unwrap(), 1.4470));
}

/// An unspecified or non-positive thickness reports unknown with no
/// capacity value, never a pass.
#[test]
fn unknown_or_implausible_thickness_is_unknown() {
    for thickness in [None, Some(0), Some(-35_000)] {
        let evaluation = evaluate(500_000, thickness, 10., CopperClass::Outer, 0.001);
        assert_eq!(evaluation.status, SegmentStatus::UnknownThickness, "thickness {thickness:?}");
        assert_eq!(evaluation.capacity_a, None);
        assert_eq!(evaluation.thickness_nm, None);
    }
}
