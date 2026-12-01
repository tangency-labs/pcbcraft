//! Request-local current-capacity evaluation for routed copper.
//!
//! The evaluation applies the published IPC-2221 current-capacity
//! relationship for rectangular copper cross-sections. It is pure
//! computation over resolved geometry: the command adapter supplies the
//! addressed net's segment widths, the stackup's finished copper
//! thicknesses and each layer's outer or inner classification, and
//! receives per-segment statuses that report unknown inputs instead of
//! guessing them.

/// The IPC-2221 current-capacity constant for outer copper layers, which
/// shed heat into air.
///
/// The relationship and both constants are published in IPC-2221 (the
/// chart reproduced as figure 6-4 of IPC-2221B) and in independent public
/// derivations such as the smps.us PCB calculator page and the
/// projectslearner.com worked example. IPC-2152 later superseded these
/// charts for conservative sizing; this evaluation does not claim
/// IPC-2152 equivalence and reports its method so callers can see that.
pub(crate) const IPC2221_K_OUTER: f64 = 0.048;

/// The IPC-2221 current-capacity constant for inner copper layers, which
/// are buried between dielectrics and shed heat less readily.
pub(crate) const IPC2221_K_INNER: f64 = 0.024;

/// The IPC-2221 temperature-rise exponent.
const RISE_EXPONENT: f64 = 0.44;

/// The IPC-2221 cross-sectional-area exponent, with the area in square mils.
const AREA_EXPONENT: f64 = 0.725;

/// Which IPC-2221 constant applies to a copper layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopperClass {
    /// The first or last copper layer of the stackup.
    Outer,
    /// A copper layer between the outer pair.
    Inner,
}

/// The evaluation outcome for one routed track segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SegmentStatus {
    /// The requested current is within the calculated capacity. A request
    /// exactly equal to the capacity is within it, matching the clearance
    /// convention that an exact match passes.
    Within,
    /// The requested current exceeds the calculated capacity.
    Exceeded,
    /// The layer's copper thickness is unspecified, so no capacity is
    /// calculated. This is a reported unknown, never a pass.
    UnknownThickness,
}

/// The evaluated current capacity of one routed track segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SegmentCapacity {
    /// The finished copper thickness the evaluation used, in nanometres,
    /// or `None` when it is unknown.
    pub(crate) thickness_nm: Option<i64>,
    /// The calculated capacity in amperes, or `None` when unknown.
    pub(crate) capacity_a: Option<f64>,
    /// Whether the requested current is within the calculated capacity.
    pub(crate) status: SegmentStatus,
}

/// Calculate the current capacity of a rectangular copper cross-section
/// under the published IPC-2221 relationship
/// `I = k · ΔT^0.44 · A^0.725`, with the area `A` in square mils.
///
/// `width_nm` and `thickness_nm` must be positive and `rise_k` must be
/// finite and positive. [`evaluate`] guards the dimensions it forwards
/// here; the command adapter validates quantities before evaluation.
pub(crate) fn ipc2221_capacity_a(width_nm: i64, thickness_nm: i64, rise_k: f64, class: CopperClass) -> f64 {
    let mils = pcbcraft_units::NM_PER_MIL as f64;
    let area_mil_sq = width_nm as f64 / mils * (thickness_nm as f64 / mils);
    let k = match class {
        CopperClass::Outer => IPC2221_K_OUTER,
        CopperClass::Inner => IPC2221_K_INNER,
    };
    k * rise_k.powf(RISE_EXPONENT) * area_mil_sq.powf(AREA_EXPONENT)
}

/// Evaluate one routed track segment against a requested current.
///
/// A layer whose finished copper thickness is unspecified evaluates to
/// [`SegmentStatus::UnknownThickness`] with no capacity value. A specified
/// thickness that is not positive would poison the fractional exponents
/// with `NaN`, so it is treated as unknown as well rather than producing a
/// meaningless result; the stackup's own validation refuses such values,
/// making this a defensive guard. `width_nm` is positive by track
/// validation, and `rise_k` and `requested_a` are finite and nonnegative,
/// with `rise_k` positive, because the command adapter rejects invalid
/// quantities before evaluation.
pub(crate) fn evaluate(width_nm: i64, thickness_nm: Option<i64>, rise_k: f64, class: CopperClass, requested_a: f64) -> SegmentCapacity {
    match thickness_nm.filter(|thickness| *thickness > 0) {
        None => SegmentCapacity { thickness_nm: None, capacity_a: None, status: SegmentStatus::UnknownThickness },
        Some(thickness) => {
            let capacity = ipc2221_capacity_a(width_nm, thickness, rise_k, class);
            let status = if requested_a > capacity { SegmentStatus::Exceeded } else { SegmentStatus::Within };
            SegmentCapacity { thickness_nm: Some(thickness), capacity_a: Some(capacity), status }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
