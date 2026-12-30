//! Outer-layer single-ended microstrip for `pcb.calculate_impedance`, evaluated by the same
//! [`microstrip`] model and inside the same scope as `pcb.estimate_impedance`.

use super::{
    CalculationMode, CalculationStatus, CoverState, CrossSection, ImpedanceSolver, LAMINATE_TO_COVER_RULE, MethodBlock, SolverOutput, Topology,
    Trial, ValidityRange, command,
    microstrip::{self, Cover, SCOPE, Section},
    stripline::{Refusal, width_for_target},
};
use crate::schematic::MAX_CENTER_NM;

/// Single-ended trace on an outer layer, bare or under a planar cover.
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceMicrostrip {
    /// The copper below the trace is known to be hatched, which the method does not model.
    pub hatched_reference: bool,
}

impl ImpedanceSolver for SurfaceMicrostrip {
    /// The [`microstrip`] method, with the scope and deviation `pcb.estimate_impedance` reports.
    fn method(&self) -> MethodBlock {
        let owned = |lines: &[&str]| lines.iter().map(|line| (*line).to_owned()).collect();
        MethodBlock {
            name: microstrip::METHOD.into(),
            topology: Some(Topology::SurfaceMicrostrip),
            formula: Some(microstrip::FORMULA.into()),
            sources: owned(&microstrip::SOURCES),
            scope: Some(command::scope()),
            sampled_deviation: Some(microstrip::SAMPLED_DEVIATION.into()),
            assumptions: owned(&microstrip::ASSUMPTIONS),
            error_limits: None,
            supported_structures: vec![Topology::SurfaceMicrostrip],
            validity: ValidityRange {
                description: "The ranges in scope, as for pcb.estimate_impedance: w, t and the cover height over the substrate height, and both Dk values. A stackup request is also refused when every zone on the reference layer is hatched. Inverse width requires ≤ 0.1% target residual at whole nanometers.".into(),
                checked: false,
                in_range: None,
            },
            accuracy: None,
            cover_rule: LAMINATE_TO_COVER_RULE.into(),
            not_checked: vec!["Loss, dispersion, roughness, etch, nearby copper, plane edges and reference continuity".into()],
        }
    }

    /// Estimate the trial width, or the whole-nanometer width that meets the target. A section
    /// outside the model's scope is refused with every axis it leaves.
    fn solve(&self, section: &CrossSection, trial: &Trial) -> SolverOutput {
        if self.hatched_reference {
            return Refusal::OutOfRange(microstrip::HATCHED_REFERENCE.into()).into_output();
        }
        match solve_width(section, trial) {
            Ok((width_nm, estimate)) => SolverOutput {
                status: Some(CalculationStatus::Estimated),
                in_range: Some(true),
                z0_ohms: Some(estimate.z0_ohms),
                effective_dk: Some(estimate.effective_dk),
                delay_ps_per_mm: Some(estimate.delay_ps_per_mm()),
                width_nm: Some(width_nm),
                ..SolverOutput::default()
            },
            Err(refusal) => refusal.into_output(),
        }
    }
}

/// The evaluated width and its estimate for either supported mode. Refuses another topology, a
/// section outside the scope, a target no width in the scope reaches, and one that no whole
/// nanometer meets within 0.1%.
fn solve_width(section: &CrossSection, trial: &Trial) -> Result<(i64, microstrip::Estimate), Refusal> {
    if section.topology != Topology::SurfaceMicrostrip {
        return Err(Refusal::NotApplicable("stack geometry does not match the surface microstrip model"));
    }
    let [span] = section.reference_spans.as_slice() else {
        return Err(Refusal::NotApplicable("surface microstrip requires one reference span"));
    };
    let cover = match &section.cover {
        Some(CoverState::Uncoated) => None,
        Some(CoverState::Coated(cover)) => Some(Cover { thickness_nm: cover.height_nm, dk_millionths: cover.dk_millionths }),
        None => return Err(Refusal::NotApplicable("surface microstrip requires a cover, or an uncoated surface")),
    };
    let height_nm = span.dielectric_thickness_nm;
    let at = |width_nm: i64| {
        let section = Section {
            width_nm,
            height_nm,
            copper_thickness_nm: section.signal_copper_thickness_nm,
            substrate_dk_millionths: section.dk_millionths,
            cover,
        };
        microstrip::estimate(&section).map_err(|reasons| Refusal::OutOfRange(reasons.join("; ").into()))
    };
    let width_nm = match trial.mode {
        CalculationMode::Forward => trial.width_nm.ok_or(Refusal::NotApplicable("missing trace width"))?,
        CalculationMode::InverseWidth => {
            let target = trial.target_z0_milliohm.ok_or(Refusal::NotApplicable("missing target impedance"))? as f64 / 1_000.;
            let [(low_n, low_d), (high_n, high_d)] = SCOPE.width_to_height;
            let low = (i128::from(height_nm) * i128::from(low_n) + i128::from(low_d) - 1) / i128::from(low_d);
            let high = (i128::from(height_nm) * i128::from(high_n) / i128::from(high_d)).min(i128::from(MAX_CENTER_NM));
            if low > high {
                return Err(Refusal::OutOfRange("no whole-nanometer width falls within the model's range".into()));
            }
            width_for_target(low as i64, high as i64, target, |width| at(width).map(|estimate| estimate.z0_ohms))?.0
        }
        CalculationMode::InverseGap => return Err(Refusal::NotApplicable("single-ended microstrip does not solve differential gap")),
    };
    Ok((width_nm, at(width_nm)?))
}
