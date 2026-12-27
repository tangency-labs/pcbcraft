//! Text for measured gaps in clearance and spacing messages.
//!
//! A measured gap is rounded down at the displayed precision and a requirement is shown
//! exactly or rounded up, so a gap below a rule never displays as equal to it: 199 999 nm
//! against a 0.2 mm clearance reads `0.199 mm` against `0.200 mm`, and 199 100 nm against a
//! 199 400 nm rule reads `0.1991 mm` against `0.1994 mm`.

/// Absorbs floating-point noise from the distance computation, so a gap that is exactly a
/// whole step (computed as `49_999.999_999_9` for `50_000`) still displays as that step.
const NOISE_NM: f64 = 1e-6;

/// The fewest millimetre decimals a message shows.
const MIN_DECIMALS: i32 = 3;

/// The most millimetre decimals a message shows: whole nanometres.
const MAX_DECIMALS: i32 = 6;

/// Round `gap_nm` down to a multiple of `step_nm`, ignoring noise below [`NOISE_NM`].
fn floored(gap_nm: f64, step_nm: f64) -> f64 {
    ((gap_nm + NOISE_NM) / step_nm).floor() * step_nm
}

/// Round `required_nm` up to a multiple of `step_nm`, ignoring noise below [`NOISE_NM`], so a
/// requirement that is already a whole step keeps its value. A zero requirement stays positive
/// zero, which rounding up would otherwise turn into `-0`.
fn ceiled(required_nm: f64, step_nm: f64) -> f64 {
    ((required_nm - NOISE_NM) / step_nm).ceil() * step_nm + 0.
}

/// Millimetres with `decimals` decimals and the unit: `0.1994 mm`.
fn at(nm: f64, decimals: i32) -> String {
    format!("{:.*} mm", decimals.unsigned_abs() as usize, nm / 1_000_000.)
}

/// A measured gap in whole nanometres, rounded down, without a unit: `199999` for
/// 199 999.6 nm.
pub(crate) fn whole_nm(gap_nm: f64) -> String {
    format!("{:.0}", floored(gap_nm, 1.))
}

/// A requirement in whole nanometres, rounded up, without a unit: `2415` for 2 414.21 nm. A
/// whole-nanometre requirement keeps its value. Pair it with [`whole_nm`] for the gap, so a gap
/// that fails the requirement never displays as meeting it.
pub(crate) fn whole_nm_up(required_nm: f64) -> String {
    format!("{:.0}", ceiled(required_nm, 1.))
}

/// A measured gap and the rule it is below, both in millimetres with the same number of
/// decimals: `("0.199 mm", "0.200 mm")` for 199 999 nm against 200 000 nm.
///
/// Three decimals are used when the rule is a whole number of micrometres; otherwise the
/// fewest extra decimals, up to whole nanometres, that show the rule exactly, so a
/// 199 400 nm rule reads `0.1994 mm`, never `0.199 mm` or `0.200 mm`. The gap is rounded down
/// at that precision. A rule with a fraction of a nanometre is rounded up to whole
/// nanometres. Because the rule text is exact or rounded up and the gap text is rounded down,
/// a gap below the rule always reads lower, except one within [`NOISE_NM`] of it.
pub(crate) fn gap_and_rule_mm(gap_nm: f64, rule_nm: f64) -> (String, String) {
    let step = |decimals: i32| 10f64.powi(MAX_DECIMALS - decimals);
    let exact = |decimals: i32| ((rule_nm / step(decimals)).round() * step(decimals) - rule_nm).abs() < NOISE_NM;
    let decimals = (MIN_DECIMALS..MAX_DECIMALS).find(|&decimals| exact(decimals)).unwrap_or(MAX_DECIMALS);
    (at(floored(gap_nm, step(decimals)), decimals), at(ceiled(rule_nm, step(decimals)), decimals))
}

#[cfg(test)]
mod tests {
    use super::{gap_and_rule_mm, whole_nm, whole_nm_up};

    /// The gap text alone, against a rule of whole micrometres.
    fn gap(gap_nm: f64) -> String {
        gap_and_rule_mm(gap_nm, 200_000.).0
    }

    #[test]
    fn gaps_below_a_rule_never_display_as_equal() {
        assert_eq!(gap(199_999.), "0.199 mm");
        assert_eq!(gap(199_999.59), "0.199 mm");
        assert_eq!(gap(200_000.), "0.200 mm");
        assert_eq!(gap(199_999.999_999_9), "0.200 mm", "noise below a micro-nanometre");
        assert_eq!(gap(50_000.), "0.050 mm");
        assert_eq!(gap(0.), "0.000 mm");
        assert_eq!(whole_nm(199_999.6), "199999");
        assert_eq!(whole_nm(200_000.), "200000");
        assert_eq!(whole_nm(119_999.999_999_9), "120000");
        assert_eq!(whole_nm(0.4), "0");
    }

    /// A rule that is not a whole number of micrometres is shown exactly, with the gap at the
    /// same precision, instead of both rounding to `0.199 mm` (#1871).
    #[test]
    fn a_rule_between_micrometres_is_shown_exactly() {
        assert_eq!(gap_and_rule_mm(199_999., 200_000.), ("0.199 mm".into(), "0.200 mm".into()));
        assert_eq!(gap_and_rule_mm(199_100., 199_400.), ("0.1991 mm".into(), "0.1994 mm".into()));
        assert_eq!(gap_and_rule_mm(150_000., 199_400.), ("0.1500 mm".into(), "0.1994 mm".into()));
        assert_eq!(gap_and_rule_mm(199_399.6, 199_400.), ("0.1993 mm".into(), "0.1994 mm".into()));
        assert_eq!(gap_and_rule_mm(199_440., 199_450.), ("0.19944 mm".into(), "0.19945 mm".into()));
        assert_eq!(gap_and_rule_mm(199_398.5, 199_399.), ("0.199398 mm".into(), "0.199399 mm".into()));
        assert_eq!(gap_and_rule_mm(2_414., 2_414.21), ("0.002414 mm".into(), "0.002415 mm".into()));
    }

    /// A requirement with a fraction of a nanometre rounds up, so a gap just below it does not
    /// read as meeting it; whole requirements keep their value (#1871).
    #[test]
    fn a_fractional_requirement_rounds_up() {
        let need = 1_000. * (1. + std::f64::consts::SQRT_2);
        assert_eq!((whole_nm(2_414.), whole_nm_up(need)), ("2414".into(), "2415".into()));
        assert_eq!(whole_nm_up(200_000.), "200000");
        assert_eq!(whole_nm_up(200_000.000_000_1), "200000", "noise above a whole nanometre");
    }

    /// A zero requirement, such as a silkscreen clearance of 0, reads as zero, not `-0`.
    #[test]
    fn a_zero_requirement_has_no_sign() {
        assert_eq!(whole_nm_up(0.), "0");
        assert_eq!(gap_and_rule_mm(0., 0.).1, "0.000 mm");
    }
}
