//! Quasi-static modal impedance for identical, edge-coupled centred stripline traces.

use std::f64::consts::{LN_2, PI};

use super::{
    AccuracyClaim, CalculationMode, CalculationStatus, CrossSection, ImpedanceSolver, MethodBlock, ReferenceSide, SolverOutput, Topology, Trial,
    ValidityRange,
    stripline::{VACUUM_IMPEDANCE_OHM, agm_one, centered_impedance},
};
use crate::schematic::MAX_CENTER_NM;

const COHN_COUPLED: &str = "S. B. Cohn, Shielded Coupled-Strip Transmission Line (1955), doi:10.1109/TMTT.1955.1124973";
const COHN_SINGLE: &str = "S. B. Cohn, Characteristic Impedance of the Shielded-Strip Transmission Line (1954), doi:10.1109/TMTT.1954.1124875";
const MAX_HEIGHT_NM: i64 = 100_000_000;
const RELATIVE_TARGET_TOLERANCE: f64 = 0.001;
const INVERSE_WIDTH_REFUSAL: &str = "coupled stripline supports forward or inverse_gap, not inverse_width";

/// Identical, centred edge-coupled stripline traces in one uniform dielectric.
#[derive(Clone, Copy, Debug, Default)]
pub struct EdgeCoupledStripline;

impl ImpedanceSolver for EdgeCoupledStripline {
    fn method(&self) -> MethodBlock {
        MethodBlock {
            name: "cohn-coupled-stripline".into(),
            topology: Some(Topology::EdgeCoupledStripline),
            formula: Some(
                "Cohn (1955) conformal zero-thickness even/odd modes with finite-thickness fringe-capacitance scaling anchored to Cohn (1954) centred wide-strip impedance; Zdiff = 2 * Zodd"
                    .into(),
            ),
            sources: vec![COHN_COUPLED.into(), COHN_SINGLE.into()],
            scope: None,
            sampled_deviation: None,
            assumptions: vec![
                "Identical centred traces in one uniform isotropic dielectric, lossless TEM propagation and ideal parallel reference planes".into(),
            ],
            error_limits: None,
            supported_structures: vec![Topology::EdgeCoupledStripline],
            validity: ValidityRange {
                description: "Identical centred traces in one uniform dielectric between ideal planes; 1 ≤ Dk ≤ 18 and equal positive adjacent dielectric heights. Board queries require positive copper thickness. B = 2H + T; 0.35 ≤ W/B ≤ 1.5, 0.05 ≤ S/B ≤ 2, 0 < T/B ≤ 0.15 and S ≥ 5T. Inverse gap requires ≤ 0.1% target residual at whole nanometers. No offset, loss, roughness or dispersion correction.".into(),
                checked: false,
                in_range: None,
            },
            accuracy: Some(AccuracyClaim {
                source: COHN_COUPLED.into(),
                page: Some("29–38, eqs. (2)–(6), (18), (20)".into()),
                statement: "Exact conformal solution for the ideal zero-thickness TEM geometry. The finite-thickness fringe-capacitance correction is approximate; no uniform physical error bound is asserted here.".into(),
            }),
            cover_rule: "not applicable: buried".into(),
            not_checked: vec!["Offset stripline, loss, roughness, etch, plane edges, nearby copper and reference continuity".into()],
        }
    }

    /// Calculate modes or solve whole-nanometer spacing. Refusals return no impedance.
    fn solve(&self, section: &CrossSection, trial: &Trial) -> SolverOutput {
        if trial.mode == CalculationMode::InverseWidth {
            return SolverOutput {
                status: Some(CalculationStatus::Unsupported),
                in_range: None,
                unsupported_reason: Some(INVERSE_WIDTH_REFUSAL.into()),
                ..SolverOutput::default()
            };
        }
        match Geometry::from_section(section, trial).and_then(|geometry| geometry.evaluate(trial)) {
            Ok((gap, even, odd)) => SolverOutput {
                status: Some(CalculationStatus::Estimated),
                in_range: Some(true),
                zdiff_ohms: Some(2.0 * odd),
                even_ohms: Some(even),
                odd_ohms: Some(odd),
                width_nm: trial.width_nm,
                gap_nm: Some(gap),
                ..SolverOutput::default()
            },
            Err(refusal) => {
                let (in_range, reason) = match refusal {
                    Refusal::OutOfRange(reason) => (Some(false), reason),
                    Refusal::Quantization => (Some(true), "no whole-nanometer gap meets the 0.1% target tolerance"),
                    Refusal::NotApplicable(reason) => (None, reason),
                };
                SolverOutput {
                    status: Some(CalculationStatus::Unsupported),
                    in_range,
                    unsupported_reason: Some(reason.into()),
                    ..SolverOutput::default()
                }
            }
        }
    }
}

enum Refusal {
    OutOfRange(&'static str),
    Quantization,
    NotApplicable(&'static str),
}

struct Geometry {
    spacing_nm: i128,
    width_nm: i64,
    thickness_nm: i128,
    gap_bounds_nm: (i64, i64),
    dk: f64,
}

impl Geometry {
    /// Check stack roles and exact integer ratios before evaluating floating-point ratios.
    fn from_section(section: &CrossSection, trial: &Trial) -> Result<Self, Refusal> {
        if section.topology != Topology::EdgeCoupledStripline {
            return Err(Refusal::NotApplicable("stack geometry does not match the edge-coupled stripline model"));
        }
        let [front, back] = section.reference_spans.as_slice() else {
            return Err(Refusal::NotApplicable("edge-coupled stripline requires two reference spans"));
        };
        if (front.side, back.side) != (ReferenceSide::Front, ReferenceSide::Back) {
            return Err(Refusal::NotApplicable("edge-coupled stripline requires front and back reference spans"));
        }
        let width = trial.width_nm.filter(|w| *w > 0).ok_or(Refusal::NotApplicable("coupled stripline requires a positive fixed width"))?;
        if front.dielectric_thickness_nm != back.dielectric_thickness_nm {
            return Err(Refusal::OutOfRange(
                "edge-coupled stripline requires equal adjacent dielectric heights; offset coupled stripline is unsupported",
            ));
        }
        let h = i128::from(front.dielectric_thickness_nm);
        let t = i128::from(section.signal_copper_thickness_nm);
        if !(1..=i128::from(MAX_HEIGHT_NM)).contains(&h) || !(1..=i128::from(MAX_HEIGHT_NM)).contains(&t) {
            return Err(Refusal::OutOfRange("edge-coupled stripline requires positive dielectric height and positive copper thickness"));
        }
        if !(1_000_000..=18_000_000).contains(&section.dk_millionths) {
            return Err(Refusal::OutOfRange("edge-coupled stripline requires 1 ≤ Dk ≤ 18"));
        }
        let b = 2 * h + t;
        let min_width = ceil_div(7 * b, 20);
        let max_width = (3 * b / 2).min(i128::from(MAX_CENTER_NM));
        if 20 * t > 3 * b || i128::from(width) < min_width || i128::from(width) > max_width {
            return Err(Refusal::OutOfRange("stripline width or copper thickness is outside the centred coupled-stripline envelope"));
        }
        let min_gap = ceil_div(b, 20).max(5 * t);
        let max_gap = (2 * b).min(i128::from(MAX_CENTER_NM));
        if min_gap > max_gap {
            return Err(Refusal::OutOfRange("no whole-nanometer gap falls within the centred coupled-stripline envelope"));
        }
        Ok(Self {
            spacing_nm: b,
            width_nm: width,
            thickness_nm: t,
            gap_bounds_nm: (min_gap as i64, max_gap as i64),
            dk: f64::from(section.dk_millionths) / 1_000_000.0,
        })
    }

    /// Forward mode checks spacing; inverse gap disregards any initial gap and keeps width fixed.
    fn evaluate(&self, trial: &Trial) -> Result<(i64, f64, f64), Refusal> {
        match trial.mode {
            CalculationMode::Forward => {
                let (low, high) = self.gap_bounds_nm;
                let gap = trial.gap_nm.ok_or(Refusal::NotApplicable("missing differential gap"))?;
                if !(low..=high).contains(&gap) {
                    return Err(Refusal::OutOfRange("gap is outside the centred coupled-stripline envelope"));
                }
                let (even, odd) = self.modes_at(gap)?;
                Ok((gap, even, odd))
            }
            CalculationMode::InverseGap => {
                let target =
                    trial.target_zdiff_milliohm.filter(|z| *z > 0).ok_or(Refusal::NotApplicable("a positive differential target is required"))?;
                self.solve_gap(target)
            }
            CalculationMode::InverseWidth => Err(Refusal::NotApplicable(INVERSE_WIDTH_REFUSAL)),
        }
    }

    /// Compare the achievable interval in the caller's integer milliohms, then solve
    /// against the unrounded forward function. A distinct endpoint target names its endpoint.
    fn solve_gap(&self, target_milliohm: u64) -> Result<(i64, f64, f64), Refusal> {
        let (mut lo, mut hi) = self.gap_bounds_nm;
        let (mut a, mut b) = (self.modes_at(lo)?, self.modes_at(hi)?);
        let rounded = |modes: (f64, f64)| (2000.0 * modes.1).round() as u64;
        let (lower, upper) = (rounded(a), rounded(b));
        if !(lower..=upper).contains(&target_milliohm) {
            return Err(Refusal::OutOfRange("differential target is outside the achievable gap interval at this width"));
        }
        let target = target_milliohm as f64 / 1000.0;
        let error = |modes: (f64, f64)| (2.0 * modes.1 - target).abs();
        let (gap, (even, odd)) = match target_milliohm {
            z if lower != upper && z == lower => (lo, a),
            z if lower != upper && z == upper => (hi, b),
            _ => {
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    let modes = self.modes_at(mid)?;
                    if 2.0 * modes.1 < target {
                        (lo, a) = (mid, modes);
                    } else {
                        (hi, b) = (mid, modes);
                    }
                }
                if error(a) <= error(b) { (lo, a) } else { (hi, b) }
            }
        };
        if error((even, odd)) > RELATIVE_TARGET_TOLERANCE * target {
            return Err(Refusal::Quantization);
        }
        Ok((gap, even, odd))
    }

    /// Evaluate at a spacing already checked against the centred coupled-stripline envelope.
    fn modes_at(&self, gap_nm: i64) -> Result<(f64, f64), Refusal> {
        let span = self.spacing_nm as f64;
        let (u, g, t) = (self.width_nm as f64 / span, gap_nm as f64 / span, self.thickness_nm as f64 / span);
        let (even, odd) = coupled_stripline(u, g, t, self.dk);
        if !even.is_finite() || !odd.is_finite() || odd <= 0.0 || even < odd {
            return Err(Refusal::OutOfRange("coupled model did not return positive, ordered modal impedances"));
        }
        Ok((even, odd))
    }
}

/// Positive operands; division rounds the minimum allowed gap or width up.
fn ceil_div(a: i128, b: i128) -> i128 {
    (a + b - 1) / b
}

/// Cohn (1955) eqs. (2)–(6), (18) and (20), in modal admittance form. Equation
/// (20) is applied only for S ≥ 5T. The uncoupled thin and finite-thickness
/// single-strip terms reuse [`centered_impedance`] (Cohn 1954, p. 56).
pub(super) fn coupled_stripline(u: f64, g: f64, t: f64, er: f64) -> (f64, f64) {
    let scale = VACUUM_IMPEDANCE_OHM / (4.0 * er.sqrt());
    let a = (PI * u / 2.0).tanh();
    let b = (PI * (u + g) / 2.0).tanh();
    let inverse_thin = |k: f64| agm_one(k) / (scale * agm_one(((1.0 - k) * (1.0 + k)).sqrt()));
    let (ye, yo) = (inverse_thin(a * b), inverse_thin(a / b));
    if t == 0.0 {
        return (ye.recip(), yo.recip());
    }
    let r = 1.0 / (1.0 - t);
    let fringe = (2.0 * r * r.ln_1p() - (r - 1.0) * ((r - 1.0) * (r + 1.0)).ln()) / PI;
    let single_thin = centered_impedance(u, 0.0, er).recip();
    let single_thick = centered_impedance(u, t, er).recip();
    let fringe_ratio = PI * fringe / (2.0 * LN_2);
    let impedance = |thin: f64| (single_thick + fringe_ratio * (thin - single_thin)).recip();
    (impedance(ye), impedance(yo))
}
