//! Pure stackup impedance calculation interface with explicit status and provenance.
//!
//! Closed-form models and external/field-solver backends plug into [`ImpedanceSolver`]. This
//! module resolves only explicitly authored stackup strata, thicknesses and pinned material
//! dielectric reports without inventing defaults, interpolating frequencies or combining mixed
//! dielectric plies without a stated rule.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    materials::{Construction, DielectricReport, DielectricValueKind, Material, MaterialRef, MeasurementAxis, ReportBasis, Source as MaterialSource},
    setup::{BoardSetup, Stratum, ThicknessBasis},
};
use crate::{CommandError, Session};

#[cfg(test)]
mod tests;

/// Read-only command evaluating trace impedance inputs and invoking the registered solver.
pub const CALCULATE_IMPEDANCE: &str = "pcb.calculate_impedance";

/// Mandatory disclaimer attached to every non-qualified calculated impedance output.
pub const UNVERIFIED_LABEL: &str = "estimate, not field-solved, not externally qualified";

/// Transmission-line geometry targeted by an impedance request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topology {
    SurfaceMicrostrip,
    EmbeddedMicrostrip,
    SymmetricStripline,
    AsymmetricStripline,
    EdgeCoupledMicrostrip,
    EdgeCoupledStripline,
}

impl Topology {
    /// Whether this geometry requires two bracketing reference layers rather than one.
    pub fn requires_two_references(self) -> bool {
        matches!(self, Self::SymmetricStripline | Self::AsymmetricStripline | Self::EdgeCoupledStripline)
    }

    /// Whether this geometry is differential and uses trace-to-trace gap spacing.
    pub fn is_differential(self) -> bool {
        matches!(self, Self::EdgeCoupledMicrostrip | Self::EdgeCoupledStripline)
    }
}

/// Direction of evaluation requested from the calculation interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalculationMode {
    Forward,
    InverseWidth,
    InverseGap,
}

/// Outcome of an impedance evaluation. Numeric answers exist only when status is `ok`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalculationStatus {
    Ok,
    Unresolved,
    Unsupported,
}

/// Qualification state of a calculation result; calculated estimates stay `estimated`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultTrust {
    TargetOnly,
    Estimated,
    FieldSolved,
    Imported,
    Stale,
}

/// Explicit criteria for choosing one authored [`DielectricReport`] on a pinned material.
/// Leaving criteria empty succeeds only when a single Dk report exists on that material.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DielectricSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_kind: Option<DielectricValueKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<MeasurementAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<ReportBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_index: Option<usize>,
}

/// Pure impedance query inputs independent of any mutable session state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpedanceRequest {
    pub signal_layer: Uuid,
    pub reference_layers: Vec<Uuid>,
    pub topology: Topology,
    pub mode: CalculationMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_z0_milliohm: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_zdiff_milliohm: Option<u64>,
    #[serde(default)]
    pub selector: DielectricSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Published applicability limits for a solver model and whether the request stayed inside them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidityRange {
    pub description: String,
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_range: Option<bool>,
}

/// Published accuracy statement for a solver model, anchored to its source and page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccuracyClaim {
    pub statement: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

/// Provenance recorded for one dielectric stratum inspected between signal and reference copper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDielectricGap {
    pub stratum_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_nm: Option<i64>,
    pub material_refs: Vec<MaterialRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dk_millionths: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub df_millionths: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<ReportBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_kind: Option<DielectricValueKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<MeasurementAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<MaterialSource>,
}

/// Exact stackup and material inputs carried alongside every impedance result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceInputs {
    pub signal_layer: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_copper_thickness_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_copper_basis: Option<ThicknessBasis>,
    pub reference_layers: Vec<Uuid>,
    pub strata_ids: Vec<Uuid>,
    pub dielectric_gaps: Vec<ResolvedDielectricGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dk_millionths: Option<u32>,
    pub selector: DielectricSelector,
}

/// Classification of a missing, unspecified or ambiguous stack input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedReason {
    MissingBoardSetup,
    UnknownCopperLayer,
    InvalidLayerOrder,
    MissingCopperThickness,
    MissingDielectricThickness,
    MissingDielectricConstruction,
    MissingMaterialReference,
    MissingDielectricReport,
    MissingDkValue,
    AmbiguousDielectricReport,
    MixedPlyNoCombiningRule,
}

/// One named missing or ambiguous input explaining why no number was produced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedInput {
    pub kind: UnresolvedReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stratum_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<MaterialRef>,
    pub detail: String,
}

/// Complete impedance calculation result with status, provenance and explicit verification state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImpedanceResult {
    pub status: CalculationStatus,
    pub trust: ResultTrust,
    pub unverified: bool,
    pub label: String,
    pub topology: Topology,
    pub mode: CalculationMode,
    pub model: String,
    pub range: ValidityRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_stated: Option<AccuracyClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z0_ohm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zdiff_ohm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<i64>,
    pub inputs: ProvenanceInputs,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<UnresolvedInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_reason: Option<String>,
}

/// Fully resolved, unambiguous stackup inputs passed to a pluggable [`ImpedanceSolver`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStackInputs {
    pub topology: Topology,
    pub mode: CalculationMode,
    pub width_nm: Option<i64>,
    pub gap_nm: Option<i64>,
    pub target_z0_milliohm: Option<u64>,
    pub target_zdiff_milliohm: Option<u64>,
    pub signal_copper_thickness_nm: i64,
    pub dielectric_thickness_nm: i64,
    pub dk_millionths: u32,
    pub provenance: ProvenanceInputs,
}

/// Pluggable calculation backend for closed-form models, 2D field solvers or imported values.
pub trait ImpedanceSolver {
    /// Human-readable model name with published citation when applicable.
    fn name(&self) -> &'static str;

    /// Stated geometric and electrical validity range for this model.
    fn validity_range(&self) -> ValidityRange;

    /// Published accuracy claim and citation, or `None` when no model is installed.
    fn accuracy_claim(&self) -> Option<AccuracyClaim>;

    /// Evaluate resolved stack inputs; must return `Unsupported` with no number out of range.
    fn solve(&self, inputs: &ResolvedStackInputs) -> ImpedanceResult;
}

/// Default solver in the base interface before closed-form models are registered.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnimplementedModelSolver;

impl ImpedanceSolver for UnimplementedModelSolver {
    fn name(&self) -> &'static str {
        "none (unregistered closed-form model)"
    }

    fn validity_range(&self) -> ValidityRange {
        ValidityRange { description: "no closed-form model registered in base calculation interface".to_owned(), checked: false, in_range: None }
    }

    fn accuracy_claim(&self) -> Option<AccuracyClaim> {
        None
    }

    fn solve(&self, inputs: &ResolvedStackInputs) -> ImpedanceResult {
        ImpedanceResult {
            status: CalculationStatus::Unsupported,
            trust: ResultTrust::TargetOnly,
            unverified: true,
            label: UNVERIFIED_LABEL.to_owned(),
            topology: inputs.topology,
            mode: inputs.mode,
            model: self.name().to_owned(),
            range: self.validity_range(),
            accuracy_stated: self.accuracy_claim(),
            z0_ohm: None,
            zdiff_ohm: None,
            width_nm: None,
            gap_nm: None,
            inputs: inputs.provenance.clone(),
            unresolved: Vec::new(),
            unsupported_reason: Some(
                "no closed-form solver model is registered for this topology in the base interface; register a model solver".to_owned(),
            ),
        }
    }
}

/// Validate request parameters that are independent of board stackup state.
fn validate_request(request: &ImpedanceRequest) -> Result<(), CommandError> {
    if request.signal_layer.is_nil() {
        return Err(CommandError::InvalidParams("signal_layer must be a non-nil layer UUID".into()));
    }
    let expected_refs = if request.topology.requires_two_references() { 2 } else { 1 };
    if request.reference_layers.len() != expected_refs || request.reference_layers.iter().any(Uuid::is_nil) {
        return Err(CommandError::InvalidParams(format!("topology requires {expected_refs} non-nil reference layer UUID(s)")));
    }
    if expected_refs == 2 && request.reference_layers[0] == request.reference_layers[1] {
        return Err(CommandError::InvalidParams("stripline reference layers must be distinct".into()));
    }
    if request.reference_layers.contains(&request.signal_layer) {
        return Err(CommandError::InvalidParams("signal_layer cannot also be a reference layer".into()));
    }
    match request.mode {
        CalculationMode::Forward => {
            if !request.width_nm.is_some_and(|w| w > 0) {
                return Err(CommandError::InvalidParams("forward mode requires positive width_nm".into()));
            }
            if request.topology.is_differential() && !request.gap_nm.is_some_and(|g| g > 0) {
                return Err(CommandError::InvalidParams("differential forward mode requires positive gap_nm".into()));
            }
        }
        CalculationMode::InverseWidth => {
            if !request.target_z0_milliohm.is_some_and(|z| z > 0) {
                return Err(CommandError::InvalidParams("inverse_width mode requires positive target_z0_milliohm".into()));
            }
        }
        CalculationMode::InverseGap => {
            if !request.topology.is_differential() {
                return Err(CommandError::InvalidParams("inverse_gap mode requires a differential topology".into()));
            }
            if !request.width_nm.is_some_and(|w| w > 0) || !request.target_zdiff_milliohm.is_some_and(|z| z > 0) {
                return Err(CommandError::InvalidParams("inverse_gap mode requires positive width_nm and target_zdiff_milliohm".into()));
            }
        }
    }
    Ok(())
}

/// Test whether one dielectric report satisfies every explicit criterion on the selector.
fn report_matches_selector(report: &DielectricReport, selector: &DielectricSelector) -> bool {
    selector.frequency_hz.is_none_or(|f| report.frequency_hz == Some(f))
        && selector.value_kind.is_none_or(|k| report.value_kind == Some(k))
        && selector.axis.is_none_or(|a| report.axis == Some(a))
        && selector.basis.is_none_or(|b| report.basis == b)
        && selector.method.as_deref().is_none_or(|m| report.method.as_deref() == Some(m))
}

/// Select a single Dk report on one pinned material without guessing or interpolating.
fn resolve_material_dk<'a>(
    material: &'a Material,
    stratum_id: Uuid,
    selector: &DielectricSelector,
    unresolved: &mut Vec<UnresolvedInput>,
) -> Option<(usize, &'a DielectricReport)> {
    let mat_ref = material.reference();
    if material.dielectric.is_empty() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingDielectricReport,
            stratum_id: Some(stratum_id),
            material: Some(mat_ref),
            detail: format!("material '{}' has no dielectric reports", material.name),
        });
        return None;
    }
    if let Some(index) = selector.report_index {
        let Some(report) = material.dielectric.get(index) else {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::MissingDielectricReport,
                stratum_id: Some(stratum_id),
                material: Some(mat_ref),
                detail: format!("report_index {index} out of range for material '{}'", material.name),
            });
            return None;
        };
        if !report_matches_selector(report, selector) {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::MissingDielectricReport,
                stratum_id: Some(stratum_id),
                material: Some(mat_ref),
                detail: format!("dielectric report {index} on material '{}' does not match selector conditions", material.name),
            });
            return None;
        }
        if report.dk_millionths.is_none() {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::MissingDkValue,
                stratum_id: Some(stratum_id),
                material: Some(mat_ref),
                detail: format!("dielectric report {index} on material '{}' omits Dk", material.name),
            });
            return None;
        }
        return Some((index, report));
    }

    let matching: Vec<(usize, &DielectricReport)> =
        material.dielectric.iter().enumerate().filter(|(_, report)| report_matches_selector(report, selector)).collect();
    if matching.is_empty() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingDielectricReport,
            stratum_id: Some(stratum_id),
            material: Some(mat_ref),
            detail: format!("no dielectric report on material '{}' matches the requested selector", material.name),
        });
        return None;
    }
    let with_dk: Vec<(usize, &DielectricReport)> = matching.iter().copied().filter(|(_, report)| report.dk_millionths.is_some()).collect();
    if with_dk.is_empty() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingDkValue,
            stratum_id: Some(stratum_id),
            material: Some(mat_ref),
            detail: format!("matching dielectric report(s) on material '{}' omit Dk", material.name),
        });
        return None;
    }
    if with_dk.len() > 1 {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::AmbiguousDielectricReport,
            stratum_id: Some(stratum_id),
            material: Some(mat_ref),
            detail: format!(
                "material '{}' has {} matching Dk reports; specify frequency_hz, value_kind, axis, basis, method or report_index",
                material.name,
                with_dk.len()
            ),
        });
        return None;
    }
    Some(with_dk[0])
}

/// Locate the physical stratum index of a copper layer in the stackup.
fn copper_stratum_index(setup: &BoardSetup, layer_id: Uuid) -> Option<usize> {
    setup.stackup().strata.iter().position(|stratum| matches!(stratum, Stratum::Copper { layer, .. } if *layer == layer_id))
}

/// Find the dielectric stratum indices between the signal copper layer and reference layer(s).
fn dielectric_indices_for_request(setup: &BoardSetup, request: &ImpedanceRequest, unresolved: &mut Vec<UnresolvedInput>) -> Vec<usize> {
    let Some(signal_idx) = copper_stratum_index(setup, request.signal_layer) else {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::UnknownCopperLayer,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: "signal_layer is not a copper stratum in the board stackup".to_owned(),
        });
        return Vec::new();
    };
    let mut ref_indices = Vec::with_capacity(request.reference_layers.len());
    for &reference in &request.reference_layers {
        match copper_stratum_index(setup, reference) {
            Some(index) => ref_indices.push(index),
            None => unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::UnknownCopperLayer,
                stratum_id: Some(reference),
                material: None,
                detail: "reference layer is not a copper stratum in the board stackup".to_owned(),
            }),
        }
    }
    if ref_indices.len() != request.reference_layers.len() {
        return Vec::new();
    }
    if request.topology.requires_two_references() {
        let low = ref_indices[0].min(ref_indices[1]);
        let high = ref_indices[0].max(ref_indices[1]);
        if !(low < signal_idx && signal_idx < high) {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::InvalidLayerOrder,
                stratum_id: Some(request.signal_layer),
                material: None,
                detail: "stripline signal_layer must sit strictly between the two reference layers in physical stack order".to_owned(),
            });
            return Vec::new();
        }
        (low + 1..high).filter(|index| matches!(setup.stackup().strata[*index], Stratum::Dielectric { .. })).collect()
    } else {
        let ref_idx = ref_indices[0];
        let low = signal_idx.min(ref_idx);
        let high = signal_idx.max(ref_idx);
        (low + 1..high).filter(|index| matches!(setup.stackup().strata[*index], Stratum::Dielectric { .. })).collect()
    }
}

/// Inspect one dielectric stratum for thickness, pinned material reference and explicit Dk report.
fn inspect_dielectric_gap(
    setup: &BoardSetup,
    stratum_index: usize,
    selector: &DielectricSelector,
    unresolved: &mut Vec<UnresolvedInput>,
) -> Option<ResolvedDielectricGap> {
    let Stratum::Dielectric { id, construction, thickness_nm, .. } = &setup.stackup().strata[stratum_index] else {
        return None;
    };
    if thickness_nm.is_none() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingDielectricThickness,
            stratum_id: Some(*id),
            material: None,
            detail: "dielectric stratum omits finished thickness_nm".to_owned(),
        });
    }

    let mut material_refs = Vec::new();
    let single_material = match construction {
        None => {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::MissingDielectricConstruction,
                stratum_id: Some(*id),
                material: None,
                detail: "dielectric stratum has no core or prepreg construction".to_owned(),
            });
            None
        }
        Some(Construction::Core { material: None, .. }) => {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::MissingMaterialReference,
                stratum_id: Some(*id),
                material: None,
                detail: "core dielectric stratum has no pinned material reference".to_owned(),
            });
            None
        }
        Some(Construction::Core { material: Some(mat_ref), .. }) => {
            material_refs.push(*mat_ref);
            Some(*mat_ref)
        }
        Some(Construction::Prepreg { plies }) => {
            let mut missing_ply_material = false;
            for ply in plies {
                match ply.material {
                    Some(mat_ref) => {
                        if !material_refs.contains(&mat_ref) {
                            material_refs.push(mat_ref);
                        }
                    }
                    None => missing_ply_material = true,
                }
            }
            if missing_ply_material {
                unresolved.push(UnresolvedInput {
                    kind: UnresolvedReason::MissingMaterialReference,
                    stratum_id: Some(*id),
                    material: None,
                    detail: "prepreg dielectric gap has one or more plies without a pinned material reference".to_owned(),
                });
                None
            } else if material_refs.len() > 1 {
                unresolved.push(UnresolvedInput {
                    kind: UnresolvedReason::MixedPlyNoCombiningRule,
                    stratum_id: Some(*id),
                    material: None,
                    detail: format!("prepreg dielectric gap mixes {} pinned materials with no stated combining rule", material_refs.len()),
                });
                None
            } else {
                material_refs.first().copied()
            }
        }
    };

    let selected = single_material.and_then(|mat_ref| {
        let material = setup.materials().iter().find(|entry| entry.reference() == mat_ref);
        match material {
            Some(entry) => resolve_material_dk(entry, *id, selector, unresolved),
            None => {
                unresolved.push(UnresolvedInput {
                    kind: UnresolvedReason::MissingMaterialReference,
                    stratum_id: Some(*id),
                    material: Some(mat_ref),
                    detail: "pinned material reference is not present in the board setup catalog".to_owned(),
                });
                None
            }
        }
    });

    Some(ResolvedDielectricGap {
        stratum_id: *id,
        thickness_nm: *thickness_nm,
        material_refs,
        report_index: selected.map(|(index, _)| index),
        dk_millionths: selected.and_then(|(_, report)| report.dk_millionths),
        df_millionths: selected.and_then(|(_, report)| report.df_millionths),
        frequency_hz: selected.and_then(|(_, report)| report.frequency_hz),
        basis: selected.map(|(_, report)| report.basis),
        value_kind: selected.and_then(|(_, report)| report.value_kind),
        axis: selected.and_then(|(_, report)| report.axis),
        source: selected.map(|(_, report)| report.source.clone()),
    })
}

/// Construct an unresolved result carrying provenance, named causes and zero numeric estimates.
fn unresolved_result(
    request: &ImpedanceRequest,
    solver: &dyn ImpedanceSolver,
    inputs: ProvenanceInputs,
    unresolved: Vec<UnresolvedInput>,
) -> ImpedanceResult {
    ImpedanceResult {
        status: CalculationStatus::Unresolved,
        trust: ResultTrust::TargetOnly,
        unverified: true,
        label: UNVERIFIED_LABEL.to_owned(),
        topology: request.topology,
        mode: request.mode,
        model: request.model.clone().unwrap_or_else(|| solver.name().to_owned()),
        range: solver.validity_range(),
        accuracy_stated: solver.accuracy_claim(),
        z0_ohm: None,
        zdiff_ohm: None,
        width_nm: None,
        gap_nm: None,
        inputs,
        unresolved,
        unsupported_reason: None,
    }
}

/// Evaluate trace impedance against a board setup using a pluggable solver.
///
/// Missing stackup setup, missing copper/dielectric thickness, missing or ambiguous Dk reports,
/// and mixed-ply dielectric gaps with no combining rule return `CalculationStatus::Unresolved`
/// with no numeric impedance, width or gap.
pub fn calculate_impedance(
    setup: Option<&BoardSetup>,
    request: &ImpedanceRequest,
    solver: &dyn ImpedanceSolver,
) -> Result<ImpedanceResult, CommandError> {
    validate_request(request)?;
    let mut unresolved = Vec::new();
    let Some(setup) = setup else {
        let inputs = ProvenanceInputs {
            signal_layer: request.signal_layer,
            signal_copper_thickness_nm: None,
            signal_copper_basis: None,
            reference_layers: request.reference_layers.clone(),
            strata_ids: Vec::new(),
            dielectric_gaps: Vec::new(),
            dk_millionths: None,
            selector: request.selector.clone(),
        };
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingBoardSetup,
            stratum_id: None,
            material: None,
            detail: "board has no initialized stackup setup".to_owned(),
        });
        return Ok(unresolved_result(request, solver, inputs, unresolved));
    };

    let signal_copper = setup.copper(request.signal_layer);
    let signal_copper_thickness_nm = signal_copper.and_then(|facts| facts.finished.map(|t| t.thickness_nm));
    let signal_copper_basis = signal_copper.and_then(|facts| facts.finished.and_then(|t| t.basis));
    if signal_copper.is_some() && signal_copper_thickness_nm.is_none() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingCopperThickness,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: "signal copper stratum omits finished thickness_nm".to_owned(),
        });
    }

    let gap_indices = dielectric_indices_for_request(setup, request, &mut unresolved);
    let mut strata_ids = vec![request.signal_layer];
    strata_ids.extend_from_slice(&request.reference_layers);
    let mut dielectric_gaps = Vec::with_capacity(gap_indices.len());
    for index in gap_indices {
        if let Some(gap) = inspect_dielectric_gap(setup, index, &request.selector, &mut unresolved) {
            strata_ids.push(gap.stratum_id);
            dielectric_gaps.push(gap);
        }
    }

    let mut resolved_dk: Option<u32> = None;
    let mut total_dielectric_nm: Option<i64> = Some(0);
    for gap in &dielectric_gaps {
        total_dielectric_nm = match (total_dielectric_nm, gap.thickness_nm) {
            (Some(acc), Some(t)) => acc.checked_add(t),
            _ => None,
        };
        if let Some(dk) = gap.dk_millionths {
            match resolved_dk {
                None => resolved_dk = Some(dk),
                Some(prev) if prev != dk => {
                    unresolved.push(UnresolvedInput {
                        kind: UnresolvedReason::MixedPlyNoCombiningRule,
                        stratum_id: Some(gap.stratum_id),
                        material: gap.material_refs.first().copied(),
                        detail: "multiple dielectric strata between signal and reference have different Dk values with no combining rule".to_owned(),
                    });
                    resolved_dk = None;
                    break;
                }
                Some(_) => {}
            }
        }
    }

    let effective_dk = if unresolved.is_empty() { resolved_dk } else { None };
    let provenance = ProvenanceInputs {
        signal_layer: request.signal_layer,
        signal_copper_thickness_nm,
        signal_copper_basis,
        reference_layers: request.reference_layers.clone(),
        strata_ids,
        dielectric_gaps,
        dk_millionths: effective_dk,
        selector: request.selector.clone(),
    };

    if !unresolved.is_empty() {
        return Ok(unresolved_result(request, solver, provenance, unresolved));
    }

    let (Some(copper_t), Some(dielectric_h), Some(dk_millionths)) = (signal_copper_thickness_nm, total_dielectric_nm, effective_dk) else {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingDielectricReport,
            stratum_id: None,
            material: None,
            detail: "stackup did not yield complete copper thickness, dielectric thickness and Dk".to_owned(),
        });
        return Ok(unresolved_result(request, solver, provenance, unresolved));
    };

    let resolved = ResolvedStackInputs {
        topology: request.topology,
        mode: request.mode,
        width_nm: request.width_nm,
        gap_nm: request.gap_nm,
        target_z0_milliohm: request.target_z0_milliohm,
        target_zdiff_milliohm: request.target_zdiff_milliohm,
        signal_copper_thickness_nm: copper_t,
        dielectric_thickness_nm: dielectric_h,
        dk_millionths,
        provenance,
    };
    Ok(solver.solve(&resolved))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandParams {
    #[serde(default)]
    board: Option<String>,
    signal_layer: Uuid,
    reference_layers: Vec<Uuid>,
    topology: Topology,
    mode: CalculationMode,
    #[serde(default)]
    width_nm: Option<i64>,
    #[serde(default)]
    gap_nm: Option<i64>,
    #[serde(default)]
    target_z0_milliohm: Option<u64>,
    #[serde(default)]
    target_zdiff_milliohm: Option<u64>,
    #[serde(default)]
    selector: DielectricSelector,
    #[serde(default)]
    model: Option<String>,
}

impl Session {
    /// Execute read-only `pcb.calculate_impedance` without mutating the project or history.
    pub(crate) fn board_calculate_impedance(&self, params: &Value) -> Result<Value, CommandError> {
        let parsed: CommandParams =
            serde_json::from_value(params.clone()).map_err(|error| CommandError::InvalidParams(format!("invalid impedance parameters: {error}")))?;
        let project = self.open_project()?;
        let target = project.resolve_board(parsed.board.as_deref())?;
        let request = ImpedanceRequest {
            signal_layer: parsed.signal_layer,
            reference_layers: parsed.reference_layers,
            topology: parsed.topology,
            mode: parsed.mode,
            width_nm: parsed.width_nm,
            gap_nm: parsed.gap_nm,
            target_z0_milliohm: parsed.target_z0_milliohm,
            target_zdiff_milliohm: parsed.target_zdiff_milliohm,
            selector: parsed.selector,
            model: parsed.model,
        };
        let result = calculate_impedance(project.board_setup(), &request, &UnimplementedModelSolver)?;
        Ok(json!({
            "revision": self.revision(),
            "board": target,
            "impedance": result,
        }))
    }
}
