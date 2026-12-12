//! Project-independent comparison of a proposed trace width against an impedance band, and the
//! closed-form outer-layer microstrip estimate behind `pcb.estimate_impedance`.
//!
//! The selected numerical method owns the estimate, its applicability, and any
//! uncertainty interval. The comparison does not assume a method or an error budget;
//! [`microstrip`] states its own scope and applies no default error bound.

mod command;
pub mod microstrip;

pub use command::ESTIMATE_IMPEDANCE;
pub(crate) use command::{
    cover_schema, error_bound_schema, section_schema, target_schema, validate_cover, validate_error_bound, validate_section, validate_target,
};

/// A nonempty closed interval in ohms with finite, strictly positive endpoints.
/// This type validates interval shape only; it does not establish model accuracy.
/// Equal endpoints represent a point, not missing data or an unqualified estimate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpedanceInterval {
    lower_ohms: f64,
    upper_ohms: f64,
}

impl ImpedanceInterval {
    /// Validate a pair of endpoints. Refuse nonpositive, nonfinite, or reversed
    /// bounds; do not sort, clamp, or substitute a default.
    pub fn new(lower_ohms: f64, upper_ohms: f64) -> Option<Self> {
        (lower_ohms.is_finite() && lower_ohms > 0.0 && upper_ohms.is_finite() && upper_ohms >= lower_ohms).then_some(Self { lower_ohms, upper_ohms })
    }

    /// Return the endpoints in ascending order, in ohms, without display rounding.
    pub fn endpoints(self) -> (f64, f64) {
        (self.lower_ohms, self.upper_ohms)
    }
}

/// What a qualified cross-section interval establishes against the requested band.
/// This is not an authorization to edit a board or a manufactured-board verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandDecision {
    /// The entire estimate interval lies in the target band.
    Keep,
    /// The estimate interval is wholly outside the target band.
    Change,
    /// The estimate interval contains both allowed and disallowed values.
    TooCloseToCall,
}

/// Compare an already qualified estimate interval to the requested closed band.
/// Callers with an unavailable interval or an unsupported method must report that
/// separately and must not pass the point estimate as a substitute. Contact with
/// a band edge counts as overlap; no tolerance is added to the supplied bounds.
///
/// ```
/// use pcbcraft_engine::board::impedance::{BandDecision, ImpedanceInterval, compare_to_band};
///
/// let estimate = ImpedanceInterval::new(48., 51.).unwrap();
/// let target = ImpedanceInterval::new(49., 53.).unwrap();
/// assert_eq!(compare_to_band(estimate, target), BandDecision::TooCloseToCall);
/// ```
#[must_use]
pub fn compare_to_band(estimate: ImpedanceInterval, target: ImpedanceInterval) -> BandDecision {
    if estimate.lower_ohms >= target.lower_ohms && estimate.upper_ohms <= target.upper_ohms {
        BandDecision::Keep
    } else if estimate.upper_ohms < target.lower_ohms || estimate.lower_ohms > target.upper_ohms {
        BandDecision::Change
    } else {
        BandDecision::TooCloseToCall
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BandDecision::{Change, Keep, TooCloseToCall};

    fn interval(low: f64, high: f64) -> ImpedanceInterval {
        ImpedanceInterval::new(low, high).unwrap()
    }

    /// A bad interval cannot accidentally become a point estimate or a usable target.
    #[test]
    fn rejects_invalid_endpoints() {
        for (low, high) in [(0., 1.), (-1., 1.), (2., 1.), (f64::NAN, 1.), (1., f64::NAN), (f64::NEG_INFINITY, 1.), (1., f64::INFINITY)] {
            assert_eq!(ImpedanceInterval::new(low, high), None, "{low}..{high}");
        }
        assert_eq!(interval(50., 50.).endpoints(), (50., 50.));
    }

    /// Both sides are symmetric, and contact from outside differs from full inclusion.
    #[test]
    fn compares_closed_bands_at_both_edges() {
        let target = interval(49., 51.);
        for (low, high, expected) in [
            (49., 51., Keep),
            (49., 49., Keep),
            (51., 51., Keep),
            (48., 49_f64.next_down(), Change),
            (51_f64.next_up(), 52., Change),
            (48., 49., TooCloseToCall),
            (51., 52., TooCloseToCall),
            (48., 52., TooCloseToCall),
        ] {
            assert_eq!(compare_to_band(interval(low, high), target), expected, "{low}..{high}");
        }
        assert_eq!(compare_to_band(interval(50., 50.), interval(50., 50.)), Keep);
        assert_eq!(compare_to_band(interval(49., 51.), interval(50., 50.)), TooCloseToCall);
    }

    /// Exercise all three agreed illustrative outcomes, not an accuracy claim.
    #[test]
    fn keeps_changes_or_defers_in_the_shared_width_example() {
        // The fixture assumes 2% relative to the reference. The comparator owns
        // neither this conversion nor the qualification of that error assumption.
        let from_example = |estimate| interval(estimate / 1.02, estimate / 0.98);
        let twelve_mil = from_example(54.1061);
        let ten_mil = from_example(59.2538);
        let narrow = interval(52.25, 57.75);
        let wide = interval(51.15, 58.85);
        assert_eq!(compare_to_band(twelve_mil, narrow), Keep);
        assert_eq!(compare_to_band(twelve_mil, wide), Keep);
        assert_eq!(compare_to_band(ten_mil, narrow), Change);
        assert_eq!(compare_to_band(ten_mil, wide), TooCloseToCall);
        // Replacing the supplied interval with ±2% of the estimate here would
        // wrongly accept this near-edge case under the fixture's error definition.
        assert_eq!(compare_to_band(from_example(100.), interval(95., 102.01)), TooCloseToCall);
    }
}
