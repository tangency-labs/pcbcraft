//! Closed-form quasi-static estimate of one single-ended outer-layer microstrip, bare or under a
//! planar dielectric cover such as solder mask.
//!
//! Pure computation over exact integer inputs: no board, stackup or command state is read here.
//!
//! # Method and sources
//!
//! - Uncoated line: E. Hammerstad and Ø. Jensen, "Accurate Models for Microstrip Computer-Aided
//!   Design", IEEE MTT-S International Microwave Symposium Digest, 1980, pp. 407–409,
//!   doi:10.1109/MWSYM.1980.1124303. The zero-thickness impedance `Z01(u)` and effective
//!   permittivity `εeff(u, εr)`, with the published strip-thickness correction to the width
//!   (`Δu1` in air, `Δur` on the substrate). The impedance is `Z01(ur) / √εeff(ur)`.
//! - Cover: a two-material exponential interpolation of the air-filled part of the field,
//!   `εeff += (εc − 1) · (1 − q) · (1 − exp(−1.55 · (t + c) / h))`, where `q` is the
//!   Hammerstad–Jensen filling factor. The decay coefficient 1.55 is the one in the IPC-2141
//!   embedded-microstrip permittivity factor. The interpolation and a 2-D quasi-static FEM
//!   comparison grid were posted on tangency-labs/pcbcraft#257 (Warmbird/pcbcraft data branch,
//!   commit 878bb70f); with a cover Dk of 1 it reduces exactly to the uncoated line.
//! - Thick copper on thin dielectric: the same grid axes solved at t/h 0.2, 0.3 and 0.4 with an
//!   independent 2-D quasi-static FEM, posted on tangency-labs/pcbcraft#1657 (ed1pl1/pcbcraft
//!   data branch, commit 823ef5a9). At t/h 0.125 it reproduces the #257 FEM to
//!   0.023% on all 108 shared points.
//!
//! The validated scope is the box those grids sample (see [`SCOPE`]). Inputs outside it are
//! refused with reasons rather than extrapolated. Over the 648 grid points inside the box the
//! largest deviation from the FEM reference was +2.45% coated and 0.22% uncoated; that is a
//! sampled observation, not an error bound, so no default bound is applied.

use super::ImpedanceInterval;

/// Stable name of this method in command reports; raised when the formula changes.
pub const METHOD: &str = "hammerstad_jensen_1980_coated_v1";

/// The formula, as both impedance commands report it.
pub(super) const FORMULA: &str = "Z0 = Z01(ur) / sqrt(eps_eff(ur)), Hammerstad-Jensen with thickness-corrected width; a cover adds (cover_dk - 1)(1 - q)(1 - exp(-1.55 (t + c) / h)) to eps_eff";

/// Published sources and comparison grids, as both impedance commands report them.
pub(super) const SOURCES: [&str; 4] = [
    "E. Hammerstad and O. Jensen, Accurate Models for Microstrip Computer-Aided Design, IEEE MTT-S International Microwave Symposium Digest, 1980, pp. 407-409, doi:10.1109/MWSYM.1980.1124303",
    "IPC-2141 embedded-microstrip permittivity factor 1 - exp(-1.55 b/h), the cover decay rate",
    "Coated-microstrip interpolation and 2-D FEM comparison grid, tangency-labs/pcbcraft#257 (Warmbird/pcbcraft data branch, commit 878bb70f)",
    "Thick-copper 2-D FEM comparison grid at t/h 0.2 to 0.4, tangency-labs/pcbcraft#1657 (ed1pl1/pcbcraft data branch, commit 823ef5a9)",
];

/// The sampled deviation, as both impedance commands report it.
pub(super) const SAMPLED_DEVIATION: &str = "Over the 648 in-scope points of the #257 and #1657 grids, the largest deviation from the 2-D FEM reference was +2.45% coated and 0.22% uncoated. This is a sample, not a bound; no error bound is applied by default.";

/// What the method takes for granted, as both impedance commands report it.
pub(super) const ASSUMPTIONS: [&str; 4] = [
    "quasi-static: frequency-independent, without dispersion or loss",
    "a single rectangular trace of the drawn width over an unbroken reference plane, without nearby copper",
    "a homogeneous, isotropic substrate",
    "a cover is a planar layer whose top lies its thickness above the copper and which fills the space beside the trace",
];

/// Why a trace over a hatched plane has no estimate.
pub(super) const HATCHED_REFERENCE: &str = "the copper layer below the trace has a hatched zone; this method needs an unbroken reference plane";

/// Vacuum wave impedance in ohms (CODATA 2022).
const VACUUM_IMPEDANCE_OHM: f64 = 376.730_313_412;

/// Speed of light in vacuum, metres per second (exact by SI definition).
const SPEED_OF_LIGHT_M_PER_S: f64 = 299_792_458.;

/// Exponential decay rate of the cover's contribution with its height over the substrate.
const COVER_DECAY_RATE: f64 = 1.55;

/// Inclusive validated ranges as exact ratios `(numerator, denominator)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    /// Trace width over substrate height.
    pub width_to_height: [(i64, i64); 2],
    /// Finished copper thickness over substrate height.
    pub thickness_to_height: [(i64, i64); 2],
    /// Cover thickness above the copper over substrate height, for a covered line.
    pub cover_to_height: [(i64, i64); 2],
    /// Substrate relative permittivity, in millionths.
    pub substrate_dk_millionths: [u32; 2],
    /// Cover relative permittivity, in millionths, for a covered line.
    pub cover_dk_millionths: [u32; 2],
}

/// The box sampled by the FEM comparison grids on #257 (t/h up to 0.125) and #1657 (t/h 0.2
/// to 0.4) for W/h 1 to 3; W/h 0.5 was sampled on #257 but declared out of scope there, with a
/// larger error.
pub const SCOPE: Scope = Scope {
    width_to_height: [(1, 1), (3, 1)],
    thickness_to_height: [(1, 50), (2, 5)],
    cover_to_height: [(1, 20), (1, 4)],
    substrate_dk_millionths: [3_500_000, 4_800_000],
    cover_dk_millionths: [3_000_000, 4_200_000],
};

/// A planar dielectric layer over the trace: `thickness_nm` above the copper top, filling the
/// space beside the trace down to the substrate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cover {
    /// Cover thickness above the copper top, in nanometres.
    pub thickness_nm: i64,
    /// Cover relative permittivity, in millionths.
    pub dk_millionths: u32,
}

/// One rectangular trace on the outer substrate over an unbroken reference plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    /// Drawn trace width, in nanometres.
    pub width_nm: i64,
    /// Substrate (dielectric) height between the trace and its reference plane, in nanometres.
    pub height_nm: i64,
    /// Finished copper thickness of the trace, in nanometres.
    pub copper_thickness_nm: i64,
    /// Substrate relative permittivity, in millionths.
    pub substrate_dk_millionths: u32,
    /// The cover, or `None` for an uncoated line in air.
    pub cover: Option<Cover>,
}

/// A quasi-static, frequency-independent estimate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// Characteristic impedance, in ohms.
    pub z0_ohms: f64,
    /// Effective relative permittivity: the squared ratio of the same line's impedance in air to
    /// `z0_ohms`.
    pub effective_dk: f64,
}

impl Estimate {
    /// Propagation delay per millimetre of line, in picoseconds: `√εeff / c0`.
    pub fn delay_ps_per_mm(self) -> f64 {
        self.effective_dk.sqrt() * 1e9 / SPEED_OF_LIGHT_M_PER_S
    }
}

/// Symmetric tolerances on the section's stackup inputs, in nanometres; zero means none known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tolerances {
    /// Substrate height tolerance.
    pub height_nm: i64,
    /// Finished copper thickness tolerance.
    pub copper_thickness_nm: i64,
}

/// The estimates at the low- and high-impedance corners of the stated tolerances.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    /// The lower impedance of the two corners.
    pub low: Estimate,
    /// The higher impedance of the two corners.
    pub high: Estimate,
}

/// Whether `numerator / denominator` lies in the inclusive exact-ratio range.
fn ratio_within(numerator: i64, denominator: i64, [(low_n, low_d), (high_n, high_d)]: [(i64, i64); 2]) -> bool {
    let (numerator, denominator) = (i128::from(numerator), i128::from(denominator));
    numerator * i128::from(low_d) >= i128::from(low_n) * denominator && numerator * i128::from(high_d) <= i128::from(high_n) * denominator
}

/// Format an exact ratio range for a reason text, for example `0.02 to 0.125`.
fn ratio_range([(low_n, low_d), (high_n, high_d)]: [(i64, i64); 2]) -> String {
    format!("{} to {}", low_n as f64 / low_d as f64, high_n as f64 / high_d as f64)
}

/// List every way `section` leaves [`SCOPE`], as reasons naming the value and the range. An
/// empty list means the section is inside the validated box. Nonpositive lengths are reported
/// too, so a caller never evaluates them.
pub fn scope_violations(section: &Section) -> Vec<String> {
    let mut reasons = Vec::new();
    if section.width_nm <= 0 || section.height_nm <= 0 || section.copper_thickness_nm <= 0 {
        reasons.push("width, substrate height and copper thickness must be positive".to_owned());
        return reasons;
    }
    let h = section.height_nm;
    let ratio = |value: i64| value as f64 / h as f64;
    if !ratio_within(section.width_nm, h, SCOPE.width_to_height) {
        reasons.push(format!("w/h = {:.3} is outside the validated {}", ratio(section.width_nm), ratio_range(SCOPE.width_to_height)));
    }
    if !ratio_within(section.copper_thickness_nm, h, SCOPE.thickness_to_height) {
        reasons.push(format!("t/h = {:.3} is outside the validated {}", ratio(section.copper_thickness_nm), ratio_range(SCOPE.thickness_to_height)));
    }
    let [low, high] = SCOPE.substrate_dk_millionths;
    if !(low..=high).contains(&section.substrate_dk_millionths) {
        reasons.push(format!(
            "substrate Dk {} is outside the validated {} to {}",
            f64::from(section.substrate_dk_millionths) / 1e6,
            f64::from(low) / 1e6,
            f64::from(high) / 1e6
        ));
    }
    if let Some(cover) = section.cover {
        if cover.thickness_nm <= 0 || !ratio_within(cover.thickness_nm, h, SCOPE.cover_to_height) {
            reasons.push(format!("c/h = {:.3} is outside the validated {}", ratio(cover.thickness_nm), ratio_range(SCOPE.cover_to_height)));
        }
        let [low, high] = SCOPE.cover_dk_millionths;
        if !(low..=high).contains(&cover.dk_millionths) {
            reasons.push(format!(
                "cover Dk {} is outside the validated {} to {}",
                f64::from(cover.dk_millionths) / 1e6,
                f64::from(low) / 1e6,
                f64::from(high) / 1e6
            ));
        }
    }
    reasons
}

/// Estimate one section inside [`SCOPE`].
///
/// # Errors
/// Returns the reasons from [`scope_violations`] when the section is outside the validated box;
/// no value is extrapolated.
pub fn estimate(section: &Section) -> Result<Estimate, Vec<String>> {
    let reasons = scope_violations(section);
    if reasons.is_empty() { Ok(evaluate(section)) } else { Err(reasons) }
}

/// Estimate the two corners of the stated tolerances: thinner substrate with thicker copper
/// gives the lower impedance, thicker substrate with thinner copper the higher. Both corners
/// must stay inside [`SCOPE`]; the returned pair is ordered by impedance in any case.
///
/// # Errors
/// Returns one reason without estimating either corner when a tolerance is negative. Otherwise
/// returns the reasons, prefixed with the corner, when a corner leaves the validated box, a
/// tolerance reaches a nonpositive length, or a corner length overflows `i64`.
pub fn spread(section: &Section, tolerances: Tolerances) -> Result<Spread, Vec<String>> {
    if tolerances.height_nm < 0 || tolerances.copper_thickness_nm < 0 {
        return Err(vec!["tolerances must not be negative".to_owned()]);
    }
    let corner = |thin_substrate: bool, label: &str| {
        let (height, copper) = if thin_substrate {
            (section.height_nm.checked_sub(tolerances.height_nm), section.copper_thickness_nm.checked_add(tolerances.copper_thickness_nm))
        } else {
            (section.height_nm.checked_add(tolerances.height_nm), section.copper_thickness_nm.checked_sub(tolerances.copper_thickness_nm))
        };
        let (Some(height_nm), Some(copper_thickness_nm)) = (height, copper) else {
            return Err(vec![format!("{label} corner: a tolerance takes a length outside the representable range")]);
        };
        let corner = Section { height_nm, copper_thickness_nm, ..*section };
        estimate(&corner).map_err(|reasons| reasons.into_iter().map(|reason| format!("{label} corner: {reason}")).collect::<Vec<_>>())
    };
    let thin = corner(true, "thin-substrate");
    let thick = corner(false, "thick-substrate");
    match (thin, thick) {
        (Ok(a), Ok(b)) => Ok(if a.z0_ohms <= b.z0_ohms { Spread { low: a, high: b } } else { Spread { low: b, high: a } }),
        (thin, thick) => Err(thin.err().into_iter().chain(thick.err()).flatten().collect()),
    }
}

/// Widen an impedance range by a caller-stated relative model error `r`, defined against the
/// reference value as in the #257 FEM comparison: `[low / (1 + r), high / (1 − r)]`.
/// `error_bound_millionths` must be from 1 to 500,000 (r up to 50%); otherwise `None`. The
/// endpoints are checked as given, before widening, so a nonpositive, nonfinite or reversed
/// range is also `None` rather than repaired by the widening.
pub fn qualified_interval(low_ohms: f64, high_ohms: f64, error_bound_millionths: u32) -> Option<ImpedanceInterval> {
    if !(1..=500_000).contains(&error_bound_millionths) || ImpedanceInterval::new(low_ohms, high_ohms).is_none() {
        return None;
    }
    let r = f64::from(error_bound_millionths) / 1e6;
    ImpedanceInterval::new(low_ohms / (1. + r), high_ohms / (1. - r))
}

/// Hammerstad–Jensen zero-thickness impedance in air of normalized width `u`.
fn air_impedance(u: f64) -> f64 {
    let f = 6. + (2. * std::f64::consts::PI - 6.) * (-(30.666 / u).powf(0.7528)).exp();
    VACUUM_IMPEDANCE_OHM / (2. * std::f64::consts::PI) * (f / u + (1. + 4. / (u * u)).sqrt()).ln()
}

/// Evaluate the formula without a scope check. Callers pass positive lengths and Dk above 1.
fn evaluate(section: &Section) -> Estimate {
    let h = section.height_nm as f64;
    let u = section.width_nm as f64 / h;
    let t = section.copper_thickness_nm as f64 / h;
    let er = f64::from(section.substrate_dk_millionths) / 1e6;
    // Hammerstad–Jensen thickness correction: width increment in air, then on the substrate.
    let coth = 1. / (6.517 * u).sqrt().tanh();
    let du_air = t / std::f64::consts::PI * (1. + 4. * std::f64::consts::E / (t * coth * coth)).ln();
    let du_substrate = 0.5 * (1. + 1. / (er - 1.).sqrt().cosh()) * du_air;
    let u_air = u + du_air;
    let ur = u + du_substrate;
    let a = 1. + ((ur.powi(4) + (ur / 52.).powi(2)) / (ur.powi(4) + 0.432)).ln() / 49. + (1. + (ur / 18.1).powi(3)).ln() / 18.7;
    let b = 0.564 * ((er - 0.9) / (er + 3.)).powf(0.053);
    // Filling factor: the share of the field on the substrate side.
    let q = 0.5 * (1. + (1. + 10. / ur).powf(-a * b));
    let mut permittivity = 1. + (er - 1.) * q;
    if let Some(cover) = section.cover {
        let cover_dk = f64::from(cover.dk_millionths) / 1e6;
        let height = t + cover.thickness_nm as f64 / h;
        permittivity += (cover_dk - 1.) * (1. - q) * (1. - (-COVER_DECAY_RATE * height).exp());
    }
    let z0_ohms = air_impedance(ur) / permittivity.sqrt();
    Estimate { z0_ohms, effective_dk: (air_impedance(u_air) / z0_ohms).powi(2) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A section in units of a 1 mm substrate height, as the #257 grid is tabulated.
    fn grid(dk: f64, width: f64, thickness: f64, cover: Option<(f64, f64)>) -> Section {
        let nm = |ratio: f64| (ratio * 1e6).round() as i64;
        Section {
            width_nm: nm(width),
            height_nm: 1_000_000,
            copper_thickness_nm: nm(thickness),
            substrate_dk_millionths: (dk * 1e6).round() as u32,
            cover: cover.map(|(dk, c)| Cover { thickness_nm: nm(c), dk_millionths: (dk * 1e6).round() as u32 }),
        }
    }

    fn relative(a: f64, b: f64) -> f64 {
        (a - b).abs() / b
    }

    /// The estimate reproduces the #257 reference script's `Z0_A` and `Z0_HJ_bare` columns
    /// (GRID.csv at Warmbird/pcbcraft@878bb70f) to rounding, and stays within the sampled
    /// deviation from that grid's 2-D FEM reference (`Z0_fem`, `Z0_fem_bare`).
    #[test]
    fn matches_the_published_grid_rows() {
        // (S, K, W/h, t/h, c/h, Z0_fem, Z0_A, Z0_fem_bare, Z0_HJ_bare)
        let rows = [
            (4.8, 4.2, 1.0, 0.125, 0.25, 59.385054, 60.569811102732864, 64.767706, 64.8309585715053),
            (4.2, 3.5, 1.5, 0.06, 0.125, 55.074081, 55.580912220107436, 57.342773, 57.37231657941855),
            (4.2, 3.5, 2.0, 0.06, 0.125, 47.098602, 47.34938499437153, 48.718673, 48.73998922288207),
            (3.5, 3.0, 3.0, 0.02, 0.05, 40.779511, 40.90128664769781, 41.268716, 41.3044450656857),
        ];
        for (s, k, w, t, c, fem, script, fem_bare, script_bare) in rows {
            let coated = estimate(&grid(s, w, t, Some((k, c)))).unwrap();
            let bare = estimate(&grid(s, w, t, None)).unwrap();
            assert!(relative(coated.z0_ohms, script) < 1e-12, "{s} {k} {w} {t} {c}: {}", coated.z0_ohms);
            assert!(relative(bare.z0_ohms, script_bare) < 1e-12, "{s} {w} {t}: {}", bare.z0_ohms);
            assert!(relative(coated.z0_ohms, fem) < 0.0201, "coated vs FEM {s} {k} {w} {t} {c}");
            assert!(relative(bare.z0_ohms, fem_bare) < 0.0015, "bare vs FEM {s} {w} {t}");
        }
    }

    /// Thick copper on thin dielectric, from the #1657 grid (n=4 mesh): the estimate stays
    /// within the sampled deviation of that FEM. The rows are the worst coated points at W/h 1
    /// and 3 for t/h 0.4, a 50 Ω-class point and one at t/h 0.2.
    #[test]
    fn matches_the_thick_copper_grid_rows() {
        // (S, K, W/h, t/h, c/h, Z0_fem, Z0_A, Z0_fem_bare, Z0_HJ_bare)
        let rows = [
            (4.2, 3.5, 2.0, 0.2, 0.05, 45.424026, 45.601740, 47.312431, 47.290333),
            (4.8, 4.2, 1.0, 0.4, 0.25, 53.934629, 55.253525, 60.649294, 60.587005),
            (4.2, 3.5, 1.5, 0.4, 0.125, 49.469186, 49.894801, 53.371923, 53.278814),
            (3.5, 4.2, 3.0, 0.4, 0.25, 36.208600, 35.741400, 39.051994, 38.966046),
        ];
        for (s, k, w, t, c, fem, script, fem_bare, script_bare) in rows {
            let coated = estimate(&grid(s, w, t, Some((k, c)))).unwrap();
            let bare = estimate(&grid(s, w, t, None)).unwrap();
            assert!(relative(coated.z0_ohms, script) < 1e-7, "{s} {k} {w} {t} {c}: {}", coated.z0_ohms);
            assert!(relative(bare.z0_ohms, script_bare) < 1e-7, "{s} {w} {t}: {}", bare.z0_ohms);
            assert!(relative(coated.z0_ohms, fem) < 0.0250, "coated vs FEM {s} {k} {w} {t} {c}");
            assert!(relative(bare.z0_ohms, fem_bare) < 0.0025, "bare vs FEM {s} {w} {t}");
        }
    }

    /// An independent published cross-check: inside its own range (0.1 < w/h < 2) the IPC-2141
    /// surface-microstrip formula `87 / √(εr + 1.41) · ln(5.98 h / (0.8 w + t))` gives 57.20 Ω
    /// for εr 4.2, w/h 1.5, t/h 0.06, within 0.5% of this method's 57.37 Ω.
    #[test]
    fn agrees_with_ipc_2141_near_fifty_ohms() {
        let ipc = 87. / (4.2_f64 + 1.41).sqrt() * (5.98_f64 / (0.8 * 1.5 + 0.06)).ln();
        let bare = estimate(&grid(4.2, 1.5, 0.06, None)).unwrap();
        assert!(relative(bare.z0_ohms, ipc) < 0.005, "{} vs {ipc}", bare.z0_ohms);
    }

    /// Air as a cover changes nothing, and a thicker or higher-Dk cover only lowers the
    /// impedance and raises the effective Dk and delay.
    #[test]
    fn cover_lowers_impedance_monotonically() {
        let bare = evaluate(&grid(4.2, 1.8, 0.1, None));
        assert!(relative(evaluate(&grid(4.2, 1.8, 0.1, Some((1., 0.1)))).z0_ohms, bare.z0_ohms) < 1e-15);
        let mut previous = bare;
        for c in [0.05, 0.1, 0.15, 0.2, 0.25] {
            let next = estimate(&grid(4.2, 1.8, 0.1, Some((3.5, c)))).unwrap();
            assert!(next.z0_ohms < previous.z0_ohms && next.effective_dk > previous.effective_dk, "c/h {c}");
            assert!(next.delay_ps_per_mm() > previous.delay_ps_per_mm());
            previous = next;
        }
        let low = estimate(&grid(4.2, 1.8, 0.1, Some((3.0, 0.1)))).unwrap();
        let high = estimate(&grid(4.2, 1.8, 0.1, Some((4.2, 0.1)))).unwrap();
        assert!(high.z0_ohms < low.z0_ohms);
    }

    /// The effective Dk lies between air and the substrate, and the delay follows it.
    #[test]
    fn reports_effective_dk_and_delay() {
        let bare = estimate(&grid(4.2, 1.5, 0.06, None)).unwrap();
        assert!(bare.effective_dk > 1. && bare.effective_dk < 4.2, "{}", bare.effective_dk);
        // 1 mm in vacuum takes 3.33564 ps.
        assert!((bare.delay_ps_per_mm() - bare.effective_dk.sqrt() * 3.335_640_951_981_52).abs() < 1e-9);
    }

    /// Every axis of the box refuses just outside it and accepts its edges exactly.
    #[test]
    fn refuses_inputs_outside_the_validated_scope() {
        assert!(estimate(&grid(4.2, 1.0, 0.02, Some((3.0, 0.05)))).is_ok());
        assert!(estimate(&grid(4.8, 3.0, 0.4, Some((4.2, 0.25)))).is_ok());
        for (section, needle) in [
            (grid(4.2, 0.5, 0.06, None), "w/h"),
            (grid(4.2, 3.1, 0.06, None), "w/h"),
            (grid(4.2, 1.5, 0.41, None), "t/h"),
            (grid(4.2, 1.5, 0.01, None), "t/h"),
            (grid(9.8, 1.5, 0.06, None), "substrate Dk"),
            (grid(4.2, 1.5, 0.06, Some((3.5, 0.02))), "c/h"),
            (grid(4.2, 1.5, 0.06, Some((3.5, 0.3))), "c/h"),
            (grid(4.2, 1.5, 0.06, Some((2.5, 0.1))), "cover Dk"),
        ] {
            let reasons = estimate(&section).unwrap_err();
            assert!(reasons.iter().any(|reason| reason.contains(needle)), "{needle}: {reasons:?}");
        }
        assert!(!estimate(&Section { copper_thickness_nm: 0, ..grid(4.2, 1.5, 0.06, None) }).unwrap_err().is_empty());
    }

    /// Tolerances widen the estimate in the physical direction, and a corner outside the box
    /// is refused rather than clamped.
    #[test]
    fn spreads_over_stated_tolerances() {
        let section = grid(4.2, 1.8, 0.1, Some((3.8, 0.1)));
        let nominal = estimate(&section).unwrap();
        let spread = spread(&section, Tolerances { height_nm: 50_000, copper_thickness_nm: 5_000 }).unwrap();
        assert!(spread.low.z0_ohms < nominal.z0_ohms && nominal.z0_ohms < spread.high.z0_ohms);
        let none = super::spread(&section, Tolerances::default()).unwrap();
        assert_eq!((none.low, none.high), (nominal, nominal));
        let reasons = super::spread(&section, Tolerances { height_nm: 760_000, copper_thickness_nm: 0 }).unwrap_err();
        assert!(reasons.iter().any(|reason| reason.starts_with("thin-substrate corner: t/h")), "{reasons:?}");
    }

    /// The caller's relative bound is applied against the reference value, as on #257.
    #[test]
    fn qualifies_an_interval_only_with_a_stated_bound() {
        let interval = qualified_interval(50., 52., 20_000).unwrap();
        let (low, high) = interval.endpoints();
        assert!((low - 50. / 1.02).abs() < 1e-12 && (high - 52. / 0.98).abs() < 1e-12);
        assert_eq!(qualified_interval(50., 52., 0), None);
        assert_eq!(qualified_interval(50., 52., 500_001), None);
    }

    /// A reversed or nonpositive range is refused as given, although widening by the bound
    /// would reorder 52..50 into a valid-looking interval.
    #[test]
    fn qualified_interval_refuses_a_reversed_range() {
        assert_eq!(qualified_interval(52., 50., 100_000), None);
        assert_eq!(qualified_interval(0., 50., 100_000), None);
        assert!(qualified_interval(50., 50., 100_000).is_some());
    }

    /// A tolerance that would overflow a corner length, or a negative one, is a reason rather
    /// than a panic, for either corner.
    #[test]
    fn spread_reports_overflowing_and_negative_tolerances() {
        let section = Section { height_nm: 200_000, ..grid(4.2, 1.8, 0.1, None) };
        let reasons = spread(&section, Tolerances { height_nm: i64::MAX, copper_thickness_nm: 0 }).unwrap_err();
        assert!(reasons.iter().any(|reason| reason.starts_with("thick-substrate corner: a tolerance takes a length")), "{reasons:?}");
        let reasons = spread(&section, Tolerances { height_nm: 0, copper_thickness_nm: i64::MAX }).unwrap_err();
        assert!(reasons.iter().any(|reason| reason.starts_with("thin-substrate corner: a tolerance takes a length")), "{reasons:?}");
        let reasons = spread(&section, Tolerances { height_nm: -1, copper_thickness_nm: 0 }).unwrap_err();
        assert_eq!(reasons, ["tolerances must not be negative"]);
    }
}
