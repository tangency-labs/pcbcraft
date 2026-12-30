//! Single-ended TEM stripline between adjacent reference planes in one uniform dielectric.

use std::{borrow::Cow, f64::consts::PI};

use super::{
    AccuracyClaim, CalculationMode, CalculationStatus, CrossSection, ImpedanceSolver, MethodBlock, SolverOutput, Topology, Trial, ValidityRange,
};
use crate::schematic::MAX_CENTER_NM;

const COHN: &str = "S. B. Cohn, Characteristic Impedance of the Shielded-Strip Transmission Line (1954), doi:10.1109/TMTT.1954.1124875";
const NARROW: &str = "I. J. Bahl and R. Garg, A Designer's Guide to Stripline Circuits, Microwaves (January 1978), pp. 90–96, narrow-strip effective width; restated in M. Steer, Microwave and RF Design II, section 3.7, eqs. (1)–(3)";
const OFFSET: &str = "AAVICO, Stripline impedance calculator, Off-centre strip (two half-capacitances); centred terms: S. B. Cohn (1954), doi:10.1109/TMTT.1954.1124875";
// Intrinsic impedance of vacuum in ohms (2022 CODATA): https://physics.nist.gov/cgi-bin/cuu/Value?z0
pub(super) const VACUUM_IMPEDANCE_OHM: f64 = 376.730_313_412;
const TARGET_TOLERANCE: f64 = 0.001;

/// Single-ended symmetric and offset stripline in a homogeneous dielectric.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stripline;

impl ImpedanceSolver for Stripline {
    fn method(&self) -> MethodBlock {
        MethodBlock {
            name: "cohn-stripline".into(),
            topology: None,
            formula: Some("Cohn wide strip, with Bahl–Garg effective width We/B = W/B − (0.35 − W/B)² / (1 + 12 t/B) below W/B = 0.35; for offset traces take the harmonic mean of the two reflected centred impedances".into()),
            sources: vec![COHN.into(), NARROW.into(), OFFSET.into()],
            scope: None,
            sampled_deviation: Some("Against an independent 2-D boundary-element solution at t/B from 0.0005 to 0.25, the largest deviation was under 1.5% centred and 2.5% offset, both at W/B below 0.35. This is a sample, not a bound.".into()),
            assumptions: vec!["Uniform isotropic dielectric, lossless TEM propagation and ideal parallel reference planes".into()],
            error_limits: None,
            supported_structures: vec![Topology::SymmetricStripline, Topology::AsymmetricStripline],
            validity: ValidityRange {
                description: "1 ≤ Dk ≤ 128; positive adjacent dielectric heights; far/near height ≤ 2 (equal for symmetric). For each reflected spacing B = 2h + t: 0.05 ≤ W/B ≤ 2 and 0 < t/B ≤ 0.25. Inverse width requires ≤ 0.1% target residual at whole nanometers.".into(),
                checked: false,
                in_range: None,
            },
            accuracy: Some(AccuracyClaim {
                source: COHN.into(),
                page: Some("52–57".into()),
                statement: "Cohn reports 1.2% agreement with the exact centred thin solution and expects comparable accuracy up to t/B = 0.25. Steer states better than 1% for the effective width at W/(B − t) > 0.05, but only for t/B < 0.025. This does not bound offset error or provide a guaranteed error limit for either geometry.".into(),
            }),
            cover_rule: "not applicable: buried".into(),
            not_checked: vec!["Loss, roughness, etch, plane edges and reference continuity".into()],
        }
    }

    /// Estimate the trial width, or the whole-nanometer width that meets the target. A section or
    /// target outside the model's range is refused with a reason and no number.
    fn solve(&self, section: &CrossSection, trial: &Trial) -> SolverOutput {
        match Geometry::from_section(section).and_then(|geometry| geometry.evaluate(trial)) {
            Ok((width, impedance)) => SolverOutput {
                status: Some(CalculationStatus::Estimated),
                in_range: Some(true),
                z0_ohms: Some(impedance),
                width_nm: Some(width),
                ..SolverOutput::default()
            },
            Err(refusal) => refusal.into_output(),
        }
    }
}

/// Distinguish applicability mismatches, out-of-range inputs, and integer quantization misses.
pub(super) enum Refusal {
    OutOfRange(Cow<'static, str>),
    Quantization,
    NotApplicable(&'static str),
}

impl Refusal {
    /// Report the refusal as `unsupported` with its reason and no number.
    pub(super) fn into_output(self) -> SolverOutput {
        let (in_range, reason) = match self {
            Self::OutOfRange(reason) => (Some(false), reason),
            Self::Quantization => (Some(true), "no integer-nanometer width meets the 0.1% target tolerance".into()),
            Self::NotApplicable(reason) => (None, reason.into()),
        };
        SolverOutput {
            status: Some(CalculationStatus::Unsupported),
            in_range,
            unsupported_reason: Some(reason.into_owned()),
            ..SolverOutput::default()
        }
    }
}

struct Geometry {
    near_spacing: i128,
    far_spacing: i128,
    thickness: i128,
    dk: f64,
}

impl Geometry {
    /// Require both sides to fit the model, checking ratios exactly before converting to floats.
    fn from_section(inputs: &CrossSection) -> Result<Self, Refusal> {
        let [front, back] = inputs.reference_spans.as_slice() else {
            return Err(Refusal::NotApplicable("stripline requires two reference spans"));
        };
        match inputs.topology {
            Topology::SymmetricStripline | Topology::AsymmetricStripline => (),
            _ => return Err(Refusal::NotApplicable("stack geometry does not match the selected stripline model")),
        }
        let (front, back) = (i128::from(front.dielectric_thickness_nm), i128::from(back.dielectric_thickness_nm));
        let (near, far) = (front.min(back), front.max(back));
        let t = i128::from(inputs.signal_copper_thickness_nm);
        if inputs.topology == Topology::SymmetricStripline && near != far {
            return Err(Refusal::OutOfRange("symmetric stripline requires equal dielectric heights".into()));
        }
        if near <= 0 || far > 2 * near || t <= 0 {
            return Err(Refusal::OutOfRange("stripline requires positive gaps, far/near height ≤ 2, and positive copper thickness".into()));
        }
        let near_spacing = 2 * near + t;
        let far_spacing = 2 * far + t;
        // Cohn (1954), pp. 52–57: finite strip thickness up to one quarter of plane spacing.
        if 4 * t > near_spacing {
            return Err(Refusal::OutOfRange("copper thickness exceeds one quarter of the nearer reflected plane spacing".into()));
        }
        if !(1_000_000..=128_000_000).contains(&inputs.dk_millionths) {
            return Err(Refusal::OutOfRange("stripline requires 1 ≤ Dk ≤ 128".into()));
        }
        Ok(Self { near_spacing, far_spacing, thickness: t, dk: f64::from(inputs.dk_millionths) / 1e6 })
    }

    /// Intersect both model width ranges in whole nanometers with the command's width ceiling.
    /// The narrow limit keeps `W / (B - t)` above the 0.05 that the effective width is published for.
    fn width_bounds(&self) -> Result<(i64, i64), Refusal> {
        let percent = 5;
        let low = (percent * self.far_spacing + 99) / 100;
        let high = (2 * self.near_spacing).min(i128::from(MAX_CENTER_NM));
        if low > high {
            return Err(Refusal::OutOfRange("no whole-nanometer width falls within both stripline spans' model ranges".into()));
        }
        Ok((low as i64, high as i64))
    }

    /// A pair of halves adds capacitance, not impedance; the harmonic mean also
    /// reproduces the centred case when both dielectric heights are equal.
    fn impedance(&self, width: i64) -> f64 {
        let term = |spacing: i128| centered_impedance(width as f64 / spacing as f64, self.thickness as f64 / spacing as f64, self.dk);
        let near = term(self.near_spacing);
        if self.near_spacing == self.far_spacing {
            return near;
        }
        let far = term(self.far_spacing);
        2.0 / (near.recip() + far.recip())
    }

    /// Outside the chosen geometric envelope or inversion bracket, return no estimate.
    fn evaluate(&self, inputs: &Trial) -> Result<(i64, f64), Refusal> {
        let (low, high) = self.width_bounds()?;
        match inputs.mode {
            CalculationMode::Forward => {
                let width = inputs.width_nm.ok_or(Refusal::NotApplicable("missing trace width"))?;
                if !(low..=high).contains(&width) {
                    return Err(Refusal::OutOfRange("width / plane spacing is outside the stripline model range".into()));
                }
                Ok((width, self.impedance(width)))
            }
            CalculationMode::InverseWidth => {
                let target = inputs.target_z0_milliohm.ok_or(Refusal::NotApplicable("missing target impedance"))? as f64 / 1_000.0;
                width_for_target(low, high, target, |width| Ok(self.impedance(width)))
            }
            CalculationMode::InverseGap => Err(Refusal::NotApplicable("single-ended stripline does not solve differential gap")),
        }
    }
}

/// Bisect `impedance`, which falls as the width grows, for the whole-nanometer width from `low`
/// to `high` nearest `target` ohms. Refuses a target outside the range's impedances, and one
/// that no whole nanometer meets within 0.1%.
pub(super) fn width_for_target(
    mut low: i64,
    mut high: i64,
    target: f64,
    impedance: impl Fn(i64) -> Result<f64, Refusal>,
) -> Result<(i64, f64), Refusal> {
    if target < impedance(high)? || target > impedance(low)? {
        return Err(Refusal::OutOfRange("target impedance is outside the model's supported width range".into()));
    }
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if impedance(mid)? >= target {
            low = mid;
        } else {
            high = mid;
        }
    }
    let (a, b) = (impedance(low)?, impedance(high)?);
    let (width, z) = if (b - target).abs() < (a - target).abs() { (high, b) } else { (low, a) };
    if (z - target).abs() > TARGET_TOLERANCE * target {
        return Err(Refusal::Quantization);
    }
    Ok((width, z))
}

/// Below this W/B the fringing fields of a strip's two edges interact.
const NARROW_WIDTH_RATIO: f64 = 0.35;

/// Cohn's exact conformal mapping at t = 0, otherwise the wide-strip fringe capacitance factor
/// (Cohn 1954; Hammood 2012, Eqs. (9)–(11)) with the Bahl–Garg effective width for a narrow
/// strip. That width meets W/B with the same slope at 0.35. Inputs are W/B and t/B.
pub(super) fn centered_impedance(width_ratio: f64, thickness_ratio: f64, dk: f64) -> f64 {
    let scale = VACUUM_IMPEDANCE_OHM / (4.0 * dk.sqrt());
    if thickness_ratio == 0.0 {
        let arg = PI * width_ratio / 2.0;
        // K(k)/K(k') = AGM(1,k)/AGM(1,k'). Evaluate both moduli directly.
        return scale * agm_one(arg.cosh().recip()) / agm_one(arg.tanh());
    }
    let q = thickness_ratio;
    let s = 1.0 - q;
    let fringe = (2.0 * s.recip().ln_1p() - q * (q * (2.0 - q) / (s * s)).ln()) / PI;
    let narrowing = (NARROW_WIDTH_RATIO - width_ratio).max(0.0).powi(2) / (1.0 + 12.0 * q);
    scale * s / (width_ratio - narrowing + fringe)
}

/// Within the width envelope the positive moduli converge to f64 precision within 12 steps.
pub(super) fn agm_one(mut b: f64) -> f64 {
    let mut a = 1.0;
    for _ in 0..12 {
        (a, b) = ((a + b) / 2.0, (a * b).sqrt());
    }
    a
}
