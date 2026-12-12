//! Pure stackup impedance calculation interface with explicit status and provenance,
//! plus project-independent comparison of a proposed trace width against an impedance band.
//!
//! Closed-form models and external/field-solver backends plug into [`ImpedanceSolver`]. This
//! module resolves only explicitly authored stackup strata, thicknesses and pinned material
//! dielectric reports without inventing defaults, interpolating frequencies or combining mixed
//! dielectric plies without a stated rule. The band comparison types ([`ImpedanceInterval`],
//! [`BandDecision`], [`compare_to_band`]) do not assume a method or an error budget.

use std::num::NonZeroU64;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    materials::{Construction, DielectricReport, DielectricValueKind, Material, MaterialRef, MeasurementAxis, ReportBasis, Source as MaterialSource},
    setup::{BoardSetup, Stratum, ThicknessBasis},
};
use crate::{CommandError, Session, schematic::MAX_CENTER_NM};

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
    /// All wire-level topology choices, serialized for command discovery.
    pub(crate) const ALL: [Self; 6] = [
        Self::SurfaceMicrostrip,
        Self::EmbeddedMicrostrip,
        Self::SymmetricStripline,
        Self::AsymmetricStripline,
        Self::EdgeCoupledMicrostrip,
        Self::EdgeCoupledStripline,
    ];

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

impl CalculationMode {
    /// All wire-level evaluation modes, serialized for command discovery.
    pub(crate) const ALL: [Self; 3] = [Self::Forward, Self::InverseWidth, Self::InverseGap];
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
/// Omitted criteria do not filter reports, but at least one criterion is needed to select a Dk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DielectricSelector {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "positive_frequency")]
    pub frequency_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub value_kind: Option<DielectricValueKind>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub axis: Option<MeasurementAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub basis: Option<ReportBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub report_index: Option<u32>,
}

/// Deserialize a supplied selector value as its declared type, not as nullable.
fn present_value<'de, D: Deserializer<'de>, T: Deserialize<'de>>(value: D) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

/// Deserialize a supplied frequency only if it is a positive integer.
fn positive_frequency<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u64>, D::Error> {
    NonZeroU64::deserialize(value).map(|frequency| Some(frequency.get()))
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
    /// Caller-supplied model preference for provenance only; does not select the solver.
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

/// The reference's direction from the signal, in physical front-to-back stack order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceSide {
    Front,
    Back,
}

/// Provenance recorded for one dielectric stratum inspected between signal and reference copper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDielectricGap {
    pub stratum_id: Uuid,
    pub reference_layer: Uuid,
    pub side: ReferenceSide,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_nm: Option<i64>,
    pub material_refs: Vec<MaterialRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_index: Option<u32>,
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
    UnsupportedReferenceSpan,
    UnsupportedTopologyGeometry,
    MissingCopperThickness,
    MissingDielectricThickness,
    MissingDielectricConstruction,
    MissingMaterialReference,
    MissingDielectricReport,
    MissingDkValue,
    DielectricSelectorRequired,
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
    /// Solver assigned to the evaluation, even if missing inputs prevented it from running.
    pub model: String,
    /// Caller-supplied model preference, separate from solver provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<String>,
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

/// One fully resolved signal-to-reference gap. Stripline heights are not summed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedReferenceSpan {
    pub reference_layer: Uuid,
    pub side: ReferenceSide,
    pub dielectric_stratum: Uuid,
    pub dielectric_thickness_nm: i64,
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
    /// Front-side reference first when both sides are present, regardless of request order.
    pub reference_spans: Vec<ResolvedReferenceSpan>,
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
            requested_model: None,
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
    if request.selector.frequency_hz == Some(0) {
        return Err(CommandError::InvalidParams("selector.frequency_hz must be positive".into()));
    }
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
    if request.target_z0_milliohm == Some(0) || request.target_zdiff_milliohm == Some(0) {
        return Err(CommandError::InvalidParams("impedance targets must be positive milliohms".into()));
    }
    if let Some(width_nm) = request.width_nm
        && !(1..=MAX_CENTER_NM).contains(&width_nm)
    {
        return Err(CommandError::InvalidParams("width_nm must be positive and within the board coordinate range".into()));
    }
    if let Some(gap_nm) = request.gap_nm
        && !(1..=MAX_CENTER_NM).contains(&gap_nm)
    {
        return Err(CommandError::InvalidParams("gap_nm must be positive and within the board coordinate range".into()));
    }
    match request.mode {
        CalculationMode::Forward => {
            if request.width_nm.is_none() {
                return Err(CommandError::InvalidParams("forward mode requires positive width_nm".into()));
            }
            if request.topology.is_differential() && request.gap_nm.is_none() {
                return Err(CommandError::InvalidParams("differential forward mode requires positive gap_nm".into()));
            }
        }
        CalculationMode::InverseWidth => {
            if request.topology.is_differential() {
                if request.target_z0_milliohm.is_some() {
                    return Err(CommandError::InvalidParams(
                        "differential inverse_width mode requires target_zdiff_milliohm, not target_z0_milliohm".into(),
                    ));
                }
                if request.gap_nm.is_none() || request.target_zdiff_milliohm.is_none() {
                    return Err(CommandError::InvalidParams(
                        "differential inverse_width mode requires positive gap_nm and target_zdiff_milliohm".into(),
                    ));
                }
            } else {
                if request.target_zdiff_milliohm.is_some() {
                    return Err(CommandError::InvalidParams(
                        "single-ended inverse_width mode requires target_z0_milliohm, not target_zdiff_milliohm".into(),
                    ));
                }
                if request.target_z0_milliohm.is_none() {
                    return Err(CommandError::InvalidParams("inverse_width mode requires positive target_z0_milliohm".into()));
                }
            }
        }
        CalculationMode::InverseGap => {
            if !request.topology.is_differential() {
                return Err(CommandError::InvalidParams("inverse_gap mode requires a differential topology".into()));
            }
            if request.target_z0_milliohm.is_some() {
                return Err(CommandError::InvalidParams("inverse_gap mode requires target_zdiff_milliohm, not target_z0_milliohm".into()));
            }
            if request.width_nm.is_none() || request.target_zdiff_milliohm.is_none() {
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
) -> Option<(u32, &'a DielectricReport)> {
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
        let Some(report) = usize::try_from(index).ok().and_then(|i| material.dielectric.get(i)) else {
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
    if *selector == DielectricSelector::default() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::DielectricSelectorRequired,
            stratum_id: Some(stratum_id),
            material: Some(mat_ref),
            detail: format!("select a dielectric report or specify a report condition for material '{}'", material.name),
        });
        return None;
    }
    with_dk.first().and_then(|&(index, report)| u32::try_from(index).ok().map(|i| (i, report)))
}

/// Locate the physical stratum index of a copper layer in the stackup.
fn copper_stratum_index(setup: &BoardSetup, layer_id: Uuid) -> Option<usize> {
    setup.stackup().strata.iter().position(|stratum| matches!(stratum, Stratum::Copper { layer, .. } if *layer == layer_id))
}

struct ReferenceSpan {
    gap_index: usize,
    reference_layer: Uuid,
    side: ReferenceSide,
}

/// Resolve each adjacent reference gap without crossing a copper stratum or discarding stack geometry.
fn reference_spans_for_request(setup: &BoardSetup, request: &ImpedanceRequest, unresolved: &mut Vec<UnresolvedInput>) -> Vec<ReferenceSpan> {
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
            Some(index) => ref_indices.push((index, reference)),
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
    ref_indices.sort_unstable_by_key(|&(index, _)| index);
    let strata = &setup.stackup().strata;
    let on_surface = signal_idx == 0 || signal_idx + 1 == strata.len();
    let invalid_order = match request.topology {
        Topology::SurfaceMicrostrip | Topology::EdgeCoupledMicrostrip if !on_surface => {
            Some("surface microstrip signal_layer must be an outer copper layer")
        }
        Topology::EmbeddedMicrostrip if on_surface => Some("embedded microstrip signal_layer must be an inner copper layer"),
        topology if topology.requires_two_references() && !(ref_indices[0].0 < signal_idx && signal_idx < ref_indices[1].0) => {
            Some("stripline signal_layer must sit strictly between the two reference layers in physical stack order")
        }
        _ => None,
    };
    if let Some(detail) = invalid_order {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::InvalidLayerOrder,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: detail.to_owned(),
        });
        return Vec::new();
    }
    if request.topology == Topology::EmbeddedMicrostrip {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::UnsupportedTopologyGeometry,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: "embedded microstrip requires modelling the dielectric on the non-reference side of the signal".to_owned(),
        });
        return Vec::new();
    }

    let mut spans = Vec::with_capacity(ref_indices.len());
    for (index, reference_layer) in ref_indices {
        let low = signal_idx.min(index);
        let high = signal_idx.max(index);
        if let [Stratum::Dielectric { .. }] = &strata[low + 1..high] {
            let side = if index < signal_idx { ReferenceSide::Front } else { ReferenceSide::Back };
            spans.push(ReferenceSpan { gap_index: low + 1, reference_layer, side });
        } else {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::UnsupportedReferenceSpan,
                stratum_id: Some(reference_layer),
                material: None,
                detail: "a reference span must contain exactly one dielectric gap and no intervening copper".to_owned(),
            });
        }
    }
    spans
}

/// Inspect one dielectric stratum for thickness, pinned material reference and explicit Dk report.
fn inspect_dielectric_gap(
    setup: &BoardSetup,
    span: ReferenceSpan,
    selector: &DielectricSelector,
    unresolved: &mut Vec<UnresolvedInput>,
) -> Option<ResolvedDielectricGap> {
    let Stratum::Dielectric { id, construction, thickness_nm, .. } = &setup.stackup().strata[span.gap_index] else {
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
        reference_layer: span.reference_layer,
        side: span.side,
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
        model: solver.name().to_owned(),
        requested_model: request.model.clone(),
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
/// with no numeric impedance, width or gap. The supplied solver determines the model attribution;
/// the optional request preference is reported separately and never selects the solver.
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

    let spans = reference_spans_for_request(setup, request, &mut unresolved);
    let mut strata_ids = vec![request.signal_layer];
    strata_ids.extend_from_slice(&request.reference_layers);
    let mut dielectric_gaps = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(gap) = inspect_dielectric_gap(setup, span, &request.selector, &mut unresolved) {
            strata_ids.push(gap.stratum_id);
            dielectric_gaps.push(gap);
        }
    }

    if request.topology == Topology::SymmetricStripline
        && let [front, back] = dielectric_gaps.as_slice()
        && let (Some(front_nm), Some(back_nm)) = (front.thickness_nm, back.thickness_nm)
        && front_nm != back_nm
    {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::UnsupportedTopologyGeometry,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: "symmetric stripline requires equal signal-to-reference heights; use asymmetric_stripline for unequal heights".to_owned(),
        });
    }

    let mut resolved_dk: Option<u32> = None;
    for gap in &dielectric_gaps {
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

    let reference_spans: Option<Vec<_>> = provenance
        .dielectric_gaps
        .iter()
        .map(|gap| {
            Some(ResolvedReferenceSpan {
                reference_layer: gap.reference_layer,
                side: gap.side,
                dielectric_stratum: gap.stratum_id,
                dielectric_thickness_nm: gap.thickness_nm?,
            })
        })
        .collect();
    let (Some(copper_t), Some(reference_spans), Some(dk_millionths)) = (signal_copper_thickness_nm, reference_spans, effective_dk) else {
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
        reference_spans,
        dk_millionths,
        provenance,
    };
    let mut result = solver.solve(&resolved);
    result.model = solver.name().to_owned();
    result.requested_model.clone_from(&request.model);
    Ok(result)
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
mod band_tests {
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
