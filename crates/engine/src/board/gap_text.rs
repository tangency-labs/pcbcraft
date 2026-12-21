//! Text for measured gaps in clearance and spacing messages.
//!
//! A measured gap is rounded down at the displayed precision, so a gap below a rule never
//! displays as equal to it: 199 999 nm against a 0.2 mm clearance reads `0.199 mm`, not
//! `0.200 mm`. Rule values themselves are exact and keep their own formatting.

/// Absorbs floating-point noise from the distance computation, so a gap that is exactly a
/// whole step (computed as `49_999.999_999_9` for `50_000`) still displays as that step.
const NOISE_NM: f64 = 1e-6;

/// Round `gap_nm` down to a multiple of `step_nm`, ignoring noise below [`NOISE_NM`].
fn floored(gap_nm: f64, step_nm: f64) -> f64 {
    ((gap_nm + NOISE_NM) / step_nm).floor() * step_nm
}

/// A measured gap in whole nanometres, rounded down, without a unit: `199999` for
/// 199 999.6 nm.
pub(crate) fn whole_nm(gap_nm: f64) -> String {
    format!("{:.0}", floored(gap_nm, 1.))
}

/// A measured gap in millimetres with three decimals, rounded down to the micrometre:
/// `0.199 mm` for 199 999 nm.
pub(crate) fn millimetres(gap_nm: f64) -> String {
    format!("{:.3} mm", floored(gap_nm, 1_000.) / 1_000_000.)
}

#[cfg(test)]
mod tests {
    use super::{millimetres, whole_nm};

    #[test]
    fn gaps_below_a_rule_never_display_as_equal() {
        assert_eq!(millimetres(199_999.), "0.199 mm");
        assert_eq!(millimetres(199_999.59), "0.199 mm");
        assert_eq!(millimetres(200_000.), "0.200 mm");
        assert_eq!(millimetres(199_999.999_999_9), "0.200 mm", "noise below a micro-nanometre");
        assert_eq!(millimetres(50_000.), "0.050 mm");
        assert_eq!(millimetres(0.), "0.000 mm");
        assert_eq!(whole_nm(199_999.6), "199999");
        assert_eq!(whole_nm(200_000.), "200000");
        assert_eq!(whole_nm(119_999.999_999_9), "120000");
        assert_eq!(whole_nm(0.4), "0");
    }
}
