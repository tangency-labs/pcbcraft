//! Read-only impedance calculation interface: a typed cross-section, one trial input, an
//! explicit status and a method block sharing the [`pcb.estimate_impedance`](ESTIMATE_IMPEDANCE)
//! result contract; project-independent comparison of an impedance interval against a band; and
//! the closed-form outer-layer microstrip estimate behind `pcb.estimate_impedance`.
//!
//! The workflow is "confirm once, then vary one input": [`calculate_impedance`] resolves a
//! [`CrossSection`] from the board stackup once and returns it in the result; the caller then
//! passes that same cross-section with a new [`Trial`] (the width or gap under trial) to
//! [`calculate_cross_section`], which needs no project. Missing values are named, never defaulted.
//!
//! Closed-form models, field solvers and imported values plug into [`ImpedanceSolver`]; this
//! command uses [`Stripline`] for buried single-ended traces, [`EdgeCoupledStripline`] for
//! buried edge-coupled differential pairs and [`SurfaceMicrostrip`] for outer single-ended traces.
//! Edge-coupled microstrip remains unsupported until follow-up work builds on [`microstrip`]
//! (#1235), the model behind both [`SurfaceMicrostrip`] and `pcb.estimate_impedance`; it states
//! its own scope and applies no default error bound. Stackup
//! resolution uses only explicitly authored strata, thicknesses, pinned material dielectric
//! reports and the recorded solder mask (through [`MASK_RULE`] / [`LAMINATE_TO_COVER_RULE`]). It
//! does not interpolate frequencies or combine mixed dielectric plies. The band comparison types
//! ([`ImpedanceInterval`], [`BandDecision`], [`compare_to_band`]) do not assume a method or an
//! error budget; [`ErrorLimits::interval`] derives an interval from a method's stated bound.

use std::num::NonZeroU64;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    materials::{Construction, DielectricReport, DielectricValueKind, Material, MaterialRef, MeasurementAxis, ReportBasis, Source as MaterialSource},
    setup::{BoardSetup, Side, Stratum, ThicknessBasis},
    view::{BoardTarget, BoardView},
};
use crate::{CommandError, Session, schematic::MAX_CENTER_NM};

#[cfg(test)]
mod tests;

mod command;
mod edge_coupled;
pub mod microstrip;
mod routed;
mod stripline;
mod surface;

pub use edge_coupled::EdgeCoupledStripline;
pub use stripline::Stripline;
pub use surface::SurfaceMicrostrip;

pub use command::ESTIMATE_IMPEDANCE;
pub(crate) use command::{
    cover_schema, error_bound_schema, section_schema, target_schema, validate_cover, validate_error_bound, validate_section, validate_target,
};
pub use routed::{
    DEFAULT_GROUP_LIMIT, MAX_GROUP_LIMIT, MAX_GROUP_SEGMENT_IDS, MAX_REPLY_BYTES, RoutedImpedanceJob, RoutedImpedanceReport, SOLVE_ROUTED_NET,
};
pub(crate) use routed::{
    coupling_search_schema, group_limit_schema, routed_mode_schema, validate_coupling_search, validate_group_limit, validate_routed_mode,
};

/// Read-only command evaluating trace impedance inputs and invoking the registered solver.
pub const CALCULATE_IMPEDANCE: &str = "pcb.calculate_impedance";

/// Version of the shared impedance report contract (`pcb.estimate_impedance` and `pcb.calculate_impedance`).
pub const REPORT_VERSION: u32 = 1;

/// Identifier of the stated laminate-to-cover rule applied to a stackup solder mask entry.
pub const MASK_RULE: &str = "recorded_mask_thickness_as_cover_over_copper";

/// Disclaimer on every result that is not qualified or external, including results with no number.
pub const UNVERIFIED_LABEL: &str = "estimate, not field-solved, not externally qualified";

/// Label of a `qualified` result.
pub const QUALIFIED_LABEL: &str = "field-solved for this cross-section; not a measurement of the manufactured board";

/// Label of an `external` result.
pub const EXTERNAL_LABEL: &str = "imported external value for this cross-section; not computed by PCBCraft";

/// How the cover over a surface signal is taken from the stackup when the request does not give it.
/// Every result's method block states this rule.
pub const LAMINATE_TO_COVER_RULE: &str = "Each cover value the request gives is used as given (source request). \
Otherwise the cover over a surface signal is read from the board stackup's solder mask entry for that surface \
(front mask over front copper, back mask over back copper; source stackup_mask, rule recorded_mask_thickness_as_cover_over_copper): \
cover height above the copper is the mask's nominal finished thickness_nm and cover Dk is the mask's dk_millionths. \
No thinning over the trace, no fill between traces and no Dk adjustment is applied. An unrecorded mask is reported as \
missing_input, never as zero thickness or a default Dk; an uncoated surface must be declared by the request.";

/// Largest layer thickness accepted in a cross-section, matching the board setup's limit (100 mm).
const MAX_LAYER_THICKNESS_NM: i64 = 100_000_000;
/// Dielectric Dk bounds in millionths, matching pinned material reports (Dk 1 to 1000).
const DIELECTRIC_DK_MILLIONTHS: std::ops::RangeInclusive<u32> = 1_000_000..=1_000_000_000;
/// Largest cover Dk in millionths, matching the stackup's solder mask entries (above 1, at most 1000).
const MAX_COVER_DK_MILLIONTHS: u32 = 1_000_000_000;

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

    /// Whether the signal sits on an outer surface, under a cover (solder mask) or declared uncoated.
    pub fn is_surface(self) -> bool {
        matches!(self, Self::SurfaceMicrostrip | Self::EdgeCoupledMicrostrip)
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

/// The one state of a result, shared with `pcb.estimate_impedance`. A number exists only for
/// `estimated`, `qualified` and `external`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalculationStatus {
    /// Computed here by a built-in method (a closed-form estimate); unverified.
    Estimated,
    /// Computed by a field solver for this exact cross-section, within the method's stated limits.
    Qualified,
    /// Imported from outside PCBCraft (for example a fabricator's impedance table) for this cross-section.
    External,
    /// A needed stackup, material or cover input is missing or ambiguous; `reasons` and `missing_inputs` name each one.
    MissingInput,
    /// The structure, stack geometry or section is not covered by the interface or method; `reasons` says why.
    Unsupported,
}

impl CalculationStatus {
    /// Whether this state carries a number.
    pub fn has_number(self) -> bool {
        matches!(self, Self::Estimated | Self::Qualified | Self::External)
    }

    /// Whether a result in this state is unverified, and the label it carries.
    fn label(self) -> (bool, &'static str) {
        match self {
            Self::Qualified => (false, QUALIFIED_LABEL),
            Self::External => (false, EXTERNAL_LABEL),
            Self::Estimated | Self::MissingInput | Self::Unsupported => (true, UNVERIFIED_LABEL),
        }
    }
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

/// Deserialize a supplied optional value as its declared type, not as nullable.
fn present_value<'de, D: Deserializer<'de>, T: Deserialize<'de>>(value: D) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

/// Deserialize a supplied frequency only if it is a positive integer.
fn positive_frequency<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u64>, D::Error> {
    NonZeroU64::deserialize(value).map(|frequency| Some(frequency.get()))
}

/// Serialize helper: omit a false flag.
fn is_false(value: &bool) -> bool {
    !*value
}

/// The one input that varies between trials on a confirmed cross-section: the mode, the width or
/// gap under trial, and the impedance target for inverse modes. Provenance: the request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trial {
    pub mode: CalculationMode,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub target_z0_milliohm: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub target_zdiff_milliohm: Option<u64>,
}

/// Where one cover value came from, matching `pcb.estimate_impedance`'s `request` and `stackup_mask` sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoverSource {
    /// Given explicitly in the request.
    #[serde(rename = "request")]
    Request,
    /// Read from the stackup's recorded solder mask through [`MASK_RULE`] / [`LAMINATE_TO_COVER_RULE`].
    #[serde(rename = "stackup_mask")]
    StackupMask,
}

/// The cover over a coated surface signal: its height above the copper and its Dk, each with its source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cover {
    pub height_nm: i64,
    pub height_source: CoverSource,
    pub dk_millionths: u32,
    pub dk_source: CoverSource,
}

/// The cover assumption and known cover values over a surface signal, matching
/// `pcb.estimate_impedance`'s `inputs.cover` contract (`source`, `rule`, `rule_text`,
/// `mask_thickness_nm`, `thickness_nm`, `dk_millionths`, `reason`) plus per-value sources so a
/// known height or Dk is preserved even while the other value is missing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverInputs {
    /// `request`, `stackup_mask`, `mixed`, `none` (declared uncoated) or `unknown` (incomplete).
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_thickness_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_source: Option<CoverSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dk_millionths: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dk_source: Option<CoverSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CoverInputs {
    /// Declared uncoated surface, matching `pcb.estimate_impedance`.
    fn uncoated() -> Self {
        Self { source: "none".to_owned(), reason: Some("the request asked for an uncoated trace".to_owned()), ..Self::default() }
    }

    /// Build `inputs.cover` from known height and Dk values (each with its source) and any
    /// recorded stackup mask thickness. Incomplete covers report `source: "unknown"` while keeping
    /// whichever value and source is already known.
    fn from_known(height: Option<(i64, CoverSource)>, dk: Option<(u32, CoverSource)>, mask_thickness_nm: Option<i64>) -> Self {
        let uses_mask = matches!(height, Some((_, CoverSource::StackupMask))) || matches!(dk, Some((_, CoverSource::StackupMask)));
        let source = match (height, dk) {
            (Some((_, CoverSource::Request)), Some((_, CoverSource::Request))) => "request",
            (Some((_, CoverSource::StackupMask)), Some((_, CoverSource::StackupMask))) => "stackup_mask",
            (Some(_), Some(_)) => "mixed",
            _ => "unknown",
        };
        Self {
            source: source.to_owned(),
            rule: uses_mask.then(|| MASK_RULE.to_owned()),
            rule_text: uses_mask.then(|| LAMINATE_TO_COVER_RULE.to_owned()),
            mask_thickness_nm: uses_mask.then_some(mask_thickness_nm).flatten(),
            thickness_nm: height.map(|(value, _)| value),
            height_source: height.map(|(_, source)| source),
            dk_millionths: dk.map(|(value, _)| value),
            dk_source: dk.map(|(_, source)| source),
            reason: None,
        }
    }

    /// Build `inputs.cover` from a confirmed [`CoverState`].
    fn from_state(state: &CoverState) -> Self {
        match state {
            CoverState::Uncoated => Self::uncoated(),
            CoverState::Coated(cover) => {
                let mask_thickness_nm = (cover.height_source == CoverSource::StackupMask).then_some(cover.height_nm);
                Self::from_known(Some((cover.height_nm, cover.height_source)), Some((cover.dk_millionths, cover.dk_source)), mask_thickness_nm)
            }
        }
    }
}

/// The cover assumption of a surface cross-section: declared uncoated, or coated with a stated cover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverState {
    /// The request declared the surface uncoated; the stackup never implies this.
    Uncoated,
    Coated(Cover),
}

/// One signal-to-reference dielectric span of a cross-section. Stripline heights are not summed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossSectionSpan {
    pub side: ReferenceSide,
    pub dielectric_thickness_nm: i64,
}

/// A confirmed, typed cross-section: every physical input a method needs except the trial input.
/// Returned by [`calculate_impedance`] once resolved from the stackup, and accepted again unchanged
/// by [`calculate_cross_section`] and by the command's `cross_section` parameter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossSection {
    pub topology: Topology,
    /// Finished signal copper thickness.
    pub signal_copper_thickness_nm: i64,
    /// Relative permittivity of the signal-to-reference dielectric, in millionths.
    pub dk_millionths: u32,
    /// Front-side reference first when both sides are present.
    pub reference_spans: Vec<CrossSectionSpan>,
    /// Required for surface topologies, refused for buried ones.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub cover: Option<CoverState>,
}

/// Pure stackup impedance query: layers to resolve, the trial input and optional cover inputs.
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
    /// Cover height above the signal copper; replaces the stackup mask's thickness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_height_nm: Option<i64>,
    /// Cover Dk in millionths; replaces the stackup mask's Dk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_dk_millionths: Option<u32>,
    /// Declares the surface uncoated; excludes the cover values.
    #[serde(default, skip_serializing_if = "is_false")]
    pub uncoated: bool,
}

impl ImpedanceRequest {
    /// The request's trial input.
    pub fn trial(&self) -> Trial {
        Trial {
            mode: self.mode,
            width_nm: self.width_nm,
            gap_nm: self.gap_nm,
            target_z0_milliohm: self.target_z0_milliohm,
            target_zdiff_milliohm: self.target_zdiff_milliohm,
        }
    }
}

/// Published applicability limits for a method and whether the request stayed inside them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidityRange {
    pub description: String,
    pub checked: bool,
    /// Whether this section lay inside the range. It is a per-section fact: the result reports only
    /// the solver's answer for the evaluated section, and never a value from the method block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_range: Option<bool>,
}

/// Published accuracy statement for a method, anchored to its source and page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccuracyClaim {
    pub statement: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

/// A method's numeric error bound: the largest relative error of its impedance against a stated reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorLimits {
    /// Largest relative error, in parts per million of the reference value; below 1,000,000.
    pub max_relative_error_ppm: u32,
    /// What the error is measured against (for example a field solver at a stated mesh).
    pub reference: String,
}

impl ErrorLimits {
    /// The interval `[z / (1 + r), z / (1 - r)]` that holds the reference value when the method's
    /// relative error against it is at most `r`; `None` for a bound of 100% or more or a bad `z`.
    ///
    /// A zero bound gives the exact point `[z, z]`. Otherwise round the exact rational endpoints
    /// outward, returning `None` if no positive finite enclosing interval exists.
    pub fn interval(&self, ohms: f64) -> Option<ImpedanceInterval> {
        const SCALE: u128 = 1_000_000;
        let ppm = u128::from(self.max_relative_error_ppm);
        if ppm >= SCALE || !ohms.is_finite() || ohms <= 0. {
            return None;
        }
        if ppm == 0 {
            return ImpedanceInterval::new(ohms, ohms);
        }
        // In units of the input's least significant bit, the endpoint is exactly
        // significand * SCALE / denominator. Subnormals use exponent 1 without the hidden bit.
        const HIDDEN: u64 = 1 << 52;
        let bits = ohms.to_bits();
        let exponent = bits >> 52;
        let significand = (bits & (HIDDEN - 1)) | if exponent == 0 { 0 } else { HIDDEN };
        let endpoint = |mut denominator: u128, round_up: bool| {
            let mut numerator = u128::from(significand) * SCALE;
            let mut exp = exponent.max(1);
            // Choose the output binade before division. The factor is in (1/2, 1e6],
            // so at most one left shift of the 73-bit numerator or 20 of the denominator
            // is needed. At exponent 1 the same units also cover all subnormals.
            if exp > 1 && numerator < denominator << 52 {
                numerator <<= 1;
                exp -= 1;
            }
            while numerator >= denominator << 53 {
                denominator <<= 1;
                exp += 1;
            }
            if exp >= 0x7ff {
                return f64::INFINITY;
            }
            // Floor or ceil once. Adding the quotient (including its hidden bit) carries
            // into the next exponent even at the subnormal/normal and overflow boundaries.
            let units = if round_up { numerator.div_ceil(denominator) } else { numerator / denominator };
            f64::from_bits(((exp - 1) << 52) + units as u64)
        };
        ImpedanceInterval::new(endpoint(SCALE + ppm, false), endpoint(SCALE - ppm, true))
    }
}

/// The method block carried with every result, sharing `pcb.estimate_impedance`'s shape: what the
/// method is, where it comes from, what it assumes, its scope and limits, how far it can be off,
/// which structures it covers, and the cover rule used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MethodBlock {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<Topology>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    pub sources: Vec<String>,
    /// Numeric validity scope table when the method publishes one (matching `pcb.estimate_impedance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Value>,
    /// Sampled deviation statement when the method publishes one (matching `pcb.estimate_impedance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampled_deviation: Option<String>,
    pub assumptions: Vec<String>,
    /// Absent when the method states no numeric bound; then no interval can be derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_limits: Option<ErrorLimits>,
    /// Topologies the method computes; any other topology is `unsupported` without calling it.
    pub supported_structures: Vec<Topology>,
    pub validity: ValidityRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<AccuracyClaim>,
    /// Surface laminate rule, or not applicable for buried stripline.
    pub cover_rule: String,
    pub not_checked: Vec<String>,
}

/// One resolved length input and its source, matching `pcb.estimate_impedance`'s `inputs.height_nm`
/// and `inputs.copper_thickness_nm` contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LengthInput {
    pub value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance_nm: Option<i64>,
    /// `stackup`, `request`, or `unknown`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<ThicknessBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dielectric: Option<Uuid>,
}

impl LengthInput {
    fn from_request(value: i64) -> Self {
        Self { value: Some(value), tolerance_nm: None, source: "request".to_owned(), basis: None, dielectric: None }
    }

    fn from_stackup(value: i64, tolerance_nm: Option<i64>, basis: Option<ThicknessBasis>, dielectric: Option<Uuid>) -> Self {
        Self { value: Some(value), tolerance_nm, source: "stackup".to_owned(), basis, dielectric }
    }

    fn unknown() -> Self {
        Self { value: None, tolerance_nm: None, source: "unknown".to_owned(), basis: None, dielectric: None }
    }
}

/// Resolved substrate Dk and its source, matching `pcb.estimate_impedance`'s `inputs.substrate_dk`
/// contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DkInput {
    pub dk_millionths: Option<u32>,
    /// `stackup`, `request`, or `unknown`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<MaterialRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<ReportBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DkInput {
    fn from_request(dk_millionths: u32) -> Self {
        Self {
            dk_millionths: Some(dk_millionths),
            source: "request".to_owned(),
            material: None,
            report_index: None,
            frequency_hz: None,
            basis: None,
            reason: None,
        }
    }

    fn unknown(reason: Option<String>) -> Self {
        Self { dk_millionths: None, source: "unknown".to_owned(), material: None, report_index: None, frequency_hz: None, basis: None, reason }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_tolerance_nm: Option<i64>,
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

/// Resolved inputs and their provenance, sharing `pcb.estimate_impedance`'s `inputs` keys
/// (`height_nm`, `copper_thickness_nm`, `substrate_dk`, `cover`) plus stackup stratum details when
/// resolved from the board stackup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceInputs {
    /// Single-span dielectric height (matching `pcb.estimate_impedance`); omitted for two-span
    /// stripline topologies, whose per-side heights live in `dielectric_gaps` and `cross_section`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_nm: Option<LengthInput>,
    pub copper_thickness_nm: LengthInput,
    pub substrate_dk: DkInput,
    /// Cover assumption and known cover values over a surface signal, also when one value is
    /// missing (`source: "unknown"`), or `source: "none"` when declared uncoated; absent for buried
    /// topologies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<CoverInputs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_layer: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_layers: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strata_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dielectric_gaps: Vec<ResolvedDielectricGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<DielectricSelector>,
}

impl ProvenanceInputs {
    /// Build `inputs` from a caller-supplied [`CrossSection`], so request-sourced runs carry the
    /// same `inputs` contract as stackup-resolved runs.
    fn from_cross_section(section: &CrossSection) -> Self {
        let height_nm = match section.reference_spans.as_slice() {
            [span] => Some(LengthInput::from_request(span.dielectric_thickness_nm)),
            _ => None,
        };
        Self {
            height_nm,
            copper_thickness_nm: LengthInput::from_request(section.signal_copper_thickness_nm),
            substrate_dk: DkInput::from_request(section.dk_millionths),
            cover: section.cover.as_ref().map(CoverInputs::from_state),
            signal_layer: None,
            reference_layers: Vec::new(),
            strata_ids: Vec::new(),
            dielectric_gaps: Vec::new(),
            selector: None,
        }
    }
}

/// Classification of a missing, unspecified or ambiguous stackup, material or cover input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedReason {
    MissingBoardSetup,
    MissingCopperThickness,
    MissingDielectricThickness,
    MissingDielectricConstruction,
    MissingMaterialReference,
    MissingDielectricReport,
    MissingDkValue,
    DielectricSelectorRequired,
    AmbiguousDielectricReport,
    MixedPlyNoCombiningRule,
    MissingCoverHeight,
    MissingCoverDk,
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

/// Where a result's cross-section came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionSource {
    /// Resolved from the board stackup; `inputs` records the strata and reports used.
    BoardStackup,
    /// Given by the caller as a typed cross-section.
    Request,
}

/// Calculated figures returned under `estimate` only when `status` carries a number (`estimated`,
/// `qualified`, or `external`), sharing `pcb.estimate_impedance`'s `estimate` keys.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImpedanceEstimate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z0_ohms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zdiff_ohms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub even_ohms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub odd_ohms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_dk: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ps_per_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<i64>,
}

/// Complete impedance result sharing `pcb.estimate_impedance`'s contract (`version`, `board`,
/// `status`, `reasons`, `inputs`, `method`, `estimate`) plus the typed `cross_section` and `trial`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImpedanceResult {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<BoardTarget>,
    pub status: CalculationStatus,
    pub reasons: Vec<String>,
    pub unverified: bool,
    pub label: String,
    pub topology: Topology,
    pub inputs: ProvenanceInputs,
    pub method: MethodBlock,
    /// Caller-supplied model preference, separate from the method that ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<String>,
    /// Present only when `status` is `estimated`, `qualified`, or `external`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<ImpedanceEstimate>,
    /// The confirmed cross-section, including the cover assumption; absent while inputs are incomplete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_section: Option<CrossSection>,
    pub section_source: SectionSource,
    /// The trial input, as requested.
    pub trial: Trial,
    /// Structured per-input missing/ambiguous causes when `status` is `missing_input`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_inputs: Vec<UnresolvedInput>,
}

/// What a solver returns. The interface keeps numbers only for `estimated`, `qualified` and
/// `external`, and turns a number state without a usable number for the mode, or one the solver
/// marks outside its validity range (`in_range: Some(false)`), into `unsupported`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolverOutput {
    pub status: Option<CalculationStatus>,
    pub in_range: Option<bool>,
    pub z0_ohms: Option<f64>,
    pub zdiff_ohms: Option<f64>,
    pub even_ohms: Option<f64>,
    pub odd_ohms: Option<f64>,
    pub effective_dk: Option<f64>,
    pub delay_ps_per_mm: Option<f64>,
    pub width_nm: Option<i64>,
    pub gap_nm: Option<i64>,
    pub unsupported_reason: Option<String>,
}

/// Pluggable calculation backend for closed-form models, 2D field solvers or imported values.
/// It sees only the typed cross-section and the trial: no project, session or stackup.
pub trait ImpedanceSolver {
    /// The method block: name, sources, assumptions, error limits, supported structures and range.
    /// Its `validity.in_range` is ignored: only [`SolverOutput::in_range`] reports range membership.
    fn method(&self) -> MethodBlock;

    /// Evaluate one trial on a validated cross-section of a supported topology. Out of the method's
    /// range it should return `unsupported` with a reason and no number; any answer with
    /// `in_range: Some(false)` is reported as `unsupported` with no number regardless of its status.
    fn solve(&self, section: &CrossSection, trial: &Trial) -> SolverOutput;
}

/// Select the built-in model without treating the caller's preference as provenance.
pub(super) fn command_solver(topology: Topology) -> &'static dyn ImpedanceSolver {
    match topology {
        Topology::SurfaceMicrostrip => &SurfaceMicrostrip { hatched_reference: false },
        Topology::SymmetricStripline | Topology::AsymmetricStripline => &Stripline,
        Topology::EdgeCoupledStripline => &EdgeCoupledStripline,
        _ => &UnimplementedModelSolver,
    }
}

/// Whether a single-ended surface request's trace lies over a layer where every zone is hatched.
fn hatched_below(view: BoardView<'_>, request: &ImpedanceRequest) -> bool {
    let Some(setup) = view.setup().filter(|_| request.topology == Topology::SurfaceMicrostrip) else { return false };
    let side = match copper_stratum_index(setup, request.signal_layer) {
        Some(0) => Side::Front,
        Some(index) if index + 1 == setup.stackup().strata.len() => Side::Back,
        _ => return false,
    };
    command::reference_is_hatched(view, setup, side, None)
}

/// Fallback solver: no method is registered, so every result is `unsupported`.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnimplementedModelSolver;

/// Name of [`UnimplementedModelSolver`]'s method.
pub const UNREGISTERED_METHOD: &str = "none (unregistered closed-form model)";

impl ImpedanceSolver for UnimplementedModelSolver {
    fn method(&self) -> MethodBlock {
        MethodBlock {
            name: UNREGISTERED_METHOD.to_owned(),
            topology: None,
            formula: None,
            sources: Vec::new(),
            scope: None,
            sampled_deviation: None,
            assumptions: Vec::new(),
            error_limits: None,
            supported_structures: Vec::new(),
            validity: ValidityRange {
                description: "no closed-form model registered in base calculation interface".to_owned(),
                checked: false,
                in_range: None,
            },
            accuracy: None,
            cover_rule: LAMINATE_TO_COVER_RULE.to_owned(),
            not_checked: Vec::new(),
        }
    }

    fn solve(&self, _section: &CrossSection, _trial: &Trial) -> SolverOutput {
        SolverOutput {
            status: Some(CalculationStatus::Unsupported),
            unsupported_reason: Some("no closed-form solver model is registered in the base interface".to_owned()),
            ..SolverOutput::default()
        }
    }
}

/// Refuse a trial that does not fit its topology, naming the field.
fn validate_trial(topology: Topology, trial: &Trial) -> Result<(), CommandError> {
    if trial.target_z0_milliohm == Some(0) || trial.target_zdiff_milliohm == Some(0) {
        return Err(CommandError::InvalidParams("impedance targets must be positive milliohms".into()));
    }
    if let Some(width_nm) = trial.width_nm
        && !(1..=MAX_CENTER_NM).contains(&width_nm)
    {
        return Err(CommandError::InvalidParams("width_nm must be positive and within the board coordinate range".into()));
    }
    if let Some(gap_nm) = trial.gap_nm
        && !(1..=MAX_CENTER_NM).contains(&gap_nm)
    {
        return Err(CommandError::InvalidParams("gap_nm must be positive and within the board coordinate range".into()));
    }
    match trial.mode {
        CalculationMode::Forward => {
            if trial.width_nm.is_none() {
                return Err(CommandError::InvalidParams("forward mode requires positive width_nm".into()));
            }
            if topology.is_differential() && trial.gap_nm.is_none() {
                return Err(CommandError::InvalidParams("differential forward mode requires positive gap_nm".into()));
            }
        }
        CalculationMode::InverseWidth => {
            if topology.is_differential() {
                if trial.target_z0_milliohm.is_some() {
                    return Err(CommandError::InvalidParams(
                        "differential inverse_width mode requires target_zdiff_milliohm, not target_z0_milliohm".into(),
                    ));
                }
                if trial.gap_nm.is_none() || trial.target_zdiff_milliohm.is_none() {
                    return Err(CommandError::InvalidParams(
                        "differential inverse_width mode requires positive gap_nm and target_zdiff_milliohm".into(),
                    ));
                }
            } else {
                if trial.target_zdiff_milliohm.is_some() {
                    return Err(CommandError::InvalidParams(
                        "single-ended inverse_width mode requires target_z0_milliohm, not target_zdiff_milliohm".into(),
                    ));
                }
                if trial.target_z0_milliohm.is_none() {
                    return Err(CommandError::InvalidParams("inverse_width mode requires positive target_z0_milliohm".into()));
                }
            }
        }
        CalculationMode::InverseGap => {
            if !topology.is_differential() {
                return Err(CommandError::InvalidParams("inverse_gap mode requires a differential topology".into()));
            }
            if trial.target_z0_milliohm.is_some() {
                return Err(CommandError::InvalidParams("inverse_gap mode requires target_zdiff_milliohm, not target_z0_milliohm".into()));
            }
            if trial.width_nm.is_none() || trial.target_zdiff_milliohm.is_none() {
                return Err(CommandError::InvalidParams("inverse_gap mode requires positive width_nm and target_zdiff_milliohm".into()));
            }
        }
    }
    Ok(())
}

/// Refuse a cover height or Dk outside the stackup mask's bounds, naming the field.
fn validate_cover_values(height_field: &str, height_nm: Option<i64>, dk_field: &str, dk_millionths: Option<u32>) -> Result<(), CommandError> {
    if height_nm.is_some_and(|height| !(1..=MAX_LAYER_THICKNESS_NM).contains(&height)) {
        return Err(CommandError::InvalidParams(format!("{height_field} must be a positive whole number of nanometers, at most 100 mm")));
    }
    if dk_millionths.is_some_and(|dk| dk <= 1_000_000 || dk > MAX_COVER_DK_MILLIONTHS) {
        return Err(CommandError::InvalidParams(format!("{dk_field} must be above 1 and at most 1000, in whole millionths")));
    }
    Ok(())
}

/// Refuse a cross-section that is incomplete or inconsistent with its topology, naming the field.
/// Required fields absent from JSON are already refused by name when the cross-section is decoded.
pub fn validate_cross_section(section: &CrossSection) -> Result<(), CommandError> {
    let topology = section.topology;
    if topology == Topology::EmbeddedMicrostrip {
        return Err(CommandError::InvalidParams(
            "cross_section.topology embedded_microstrip is not representable: it needs the dielectric over the signal".into(),
        ));
    }
    if !(1..=MAX_LAYER_THICKNESS_NM).contains(&section.signal_copper_thickness_nm) {
        return Err(CommandError::InvalidParams(
            "cross_section.signal_copper_thickness_nm must be a positive whole number of nanometers, at most 100 mm".into(),
        ));
    }
    if !DIELECTRIC_DK_MILLIONTHS.contains(&section.dk_millionths) {
        return Err(CommandError::InvalidParams("cross_section.dk_millionths must be from 1 to 1000, in whole millionths".into()));
    }
    let expected = if topology.requires_two_references() { 2 } else { 1 };
    if section.reference_spans.len() != expected {
        return Err(CommandError::InvalidParams(format!("cross_section.reference_spans must list {expected} span(s) for this topology")));
    }
    if section.reference_spans.iter().any(|span| !(1..=MAX_LAYER_THICKNESS_NM).contains(&span.dielectric_thickness_nm)) {
        return Err(CommandError::InvalidParams(
            "cross_section.reference_spans dielectric_thickness_nm must be a positive whole number of nanometers, at most 100 mm".into(),
        ));
    }
    if let [front, back] = section.reference_spans.as_slice() {
        if (front.side, back.side) != (ReferenceSide::Front, ReferenceSide::Back) {
            return Err(CommandError::InvalidParams("cross_section.reference_spans must list the front span, then the back span".into()));
        }
        if topology == Topology::SymmetricStripline && front.dielectric_thickness_nm != back.dielectric_thickness_nm {
            return Err(CommandError::InvalidParams(
                "cross_section symmetric_stripline requires equal span heights; use asymmetric_stripline".into(),
            ));
        }
    }
    match (&section.cover, topology.is_surface()) {
        (None, true) => Err(CommandError::InvalidParams(
            "cross_section.cover is required for surface topologies: coated (height, Dk and their sources) or uncoated".into(),
        )),
        (Some(_), false) => Err(CommandError::InvalidParams("cross_section.cover applies only to surface topologies".into())),
        (Some(CoverState::Coated(cover)), true) => validate_cover_values(
            "cross_section.cover.height_nm",
            Some(cover.height_nm),
            "cross_section.cover.dk_millionths",
            Some(cover.dk_millionths),
        ),
        _ => Ok(()),
    }
}

/// JSON schema of the command's `cross_section` parameter.
pub(crate) fn cross_section_schema() -> Value {
    let thickness = json!({"type":"integer","minimum":1,"maximum":MAX_LAYER_THICKNESS_NM});
    let source = json!({"type":"string","enum":["request","stackup_mask"]});
    let confirmed: Vec<_> = Topology::ALL.into_iter().filter(|t| *t != Topology::EmbeddedMicrostrip).collect();
    let surface: Vec<_> = confirmed.iter().filter(|t| t.is_surface()).collect();
    json!({
        "type":"object",
        "if":{"properties":{"topology":{"enum":surface}}},
        "then":{"required":["cover"],"properties":{"reference_spans":{"maxItems":1}}},
        "else":{"properties":{"cover":false,"reference_spans":{"minItems":2,"prefixItems":[
            {"properties":{"side":{"const":"front"}}}, {"properties":{"side":{"const":"back"}}}
        ]}}},
        "properties":{
            "topology":{"type":"string","enum":confirmed},
            "signal_copper_thickness_nm":thickness,
            "dk_millionths":{"type":"integer","minimum":DIELECTRIC_DK_MILLIONTHS.start(),"maximum":DIELECTRIC_DK_MILLIONTHS.end()},
            "reference_spans":{
                "type":"array","minItems":1,"maxItems":2,
                "items":{
                    "type":"object",
                    "properties":{"side":{"type":"string","enum":["front","back"]},"dielectric_thickness_nm":thickness},
                    "required":["side","dielectric_thickness_nm"],
                    "additionalProperties":false
                }
            },
            "cover":{"oneOf":[
                {"type":"string","enum":["uncoated"]},
                {
                    "type":"object",
                    "properties":{"coated":{
                        "type":"object",
                        "properties":{
                            "height_nm":thickness,
                            "height_source":source,
                            "dk_millionths":{"type":"integer","exclusiveMinimum":1_000_000,"maximum":MAX_COVER_DK_MILLIONTHS},
                            "dk_source":source
                        },
                        "required":["height_nm","height_source","dk_millionths","dk_source"],
                        "additionalProperties":false
                    }},
                    "required":["coated"],
                    "additionalProperties":false
                }
            ]}
        },
        "required":["topology","signal_copper_thickness_nm","dk_millionths","reference_spans"],
        "additionalProperties":false
    })
}

/// Stack inputs the command resolves a cross-section from; required (the first three) without a
/// `cross_section`, refused with one.
pub(crate) const STACK_INPUTS: [&str; 7] =
    ["signal_layer", "reference_layers", "topology", "selector", "cover_height_nm", "cover_dk_millionths", "uncoated"];

/// The command's two exclusive request forms, published as the parameter schema's top-level
/// `oneOf`: a `cross_section` without any stack input, or the signal layer, reference layers and
/// topology without a `cross_section`. The handler enforces the same rule for unvalidated callers.
pub(crate) fn request_forms() -> Value {
    let excluded: serde_json::Map<String, Value> = STACK_INPUTS.iter().map(|name| ((*name).to_owned(), Value::Bool(false))).collect();
    let required = &STACK_INPUTS[..3];
    // Embedded microstrip has one reference like a surface trace, but cannot take a cover.
    let two_refs: Vec<_> = Topology::ALL.into_iter().filter(|t| t.requires_two_references()).collect();
    let surface: Vec<_> = Topology::ALL.into_iter().filter(|t| t.is_surface()).collect();
    json!([
        {"required":["cross_section"],"properties":excluded},
        {
            "required":required,"properties":{"cross_section":false},
            "allOf":[
                {
                    "if":{"properties":{"topology":{"enum":two_refs}}},
                    "then":{"properties":{"reference_layers":{"minItems":2}}},
                    "else":{"properties":{"reference_layers":{"maxItems":1}}}
                },
                {
                    "if":{"properties":{"topology":{"enum":surface}}},
                    "then":{
                        "if":{"required":["uncoated"],"properties":{"uncoated":{"const":true}}},
                        "then":{"properties":{"cover_height_nm":false,"cover_dk_millionths":false}}
                    },
                    "else":{"properties":{"cover_height_nm":false,"cover_dk_millionths":false,"uncoated":{"const":false}}}
                }
            ]
        }
    ])
}

/// Apply the same trial rules to either location of the topology. The exclusive forms
/// ensure exactly one location exists, so the absent property imposes no constraint.
pub(crate) fn trial_schema() -> Value {
    let pairs: Vec<_> = Topology::ALL.into_iter().filter(|t| t.is_differential()).collect();
    let topology = json!({"topology":{"enum":pairs}});
    json!({
        "if":{"properties":{"topology":topology["topology"],"cross_section":{"properties":topology}}},
        "then":{"oneOf":[
            {"properties":{"mode":{"const":"forward"}},"required":["width_nm","gap_nm"]},
            {"properties":{"mode":{"const":"inverse_width"},"target_z0_milliohm":false},"required":["gap_nm","target_zdiff_milliohm"]},
            {"properties":{"mode":{"const":"inverse_gap"},"target_z0_milliohm":false},"required":["width_nm","target_zdiff_milliohm"]}
        ]},
        "else":{"oneOf":[
            {"properties":{"mode":{"const":"forward"}},"required":["width_nm"]},
            {"properties":{"mode":{"const":"inverse_width"},"target_zdiff_milliohm":false},"required":["target_z0_milliohm"]}
        ]}
    })
}

/// Serde also accepts positional arrays for structs and tagged objects for unit variants.
/// Spans, coated covers and selectors instead have named fields with scalar values.
fn is_scalar_object(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.values().all(|v| !v.is_array() && !v.is_object()))
}

/// An empty selector object leaves Dk unselected. Check field types and values at decode time.
pub(crate) fn check_selector_shape(value: &Value) -> Result<(), &'static str> {
    is_scalar_object(value).then_some(()).ok_or("must be a dielectric report selector object with scalar fields")
}

/// Check the section's JSON shapes before decoding. Leave required fields and physical
/// constraints to the decoder and `validate_cross_section` so they retain their diagnostics.
pub(crate) fn check_cross_section_param(value: &Value) -> Result<(), &'static str> {
    if !value.is_object() {
        return Err("must be a cross_section object, as returned by an earlier result");
    }
    if value.get("topology").is_some_and(|topology| !topology.is_string()) {
        return Err("cross_section.topology must be a string");
    }
    if let Some(spans) = value.get("reference_spans")
        && !spans.as_array().is_some_and(|items| items.iter().all(is_scalar_object))
    {
        return Err("cross_section.reference_spans must list span objects with scalar fields");
    }
    if let Some(cover) = value.get("cover")
        && cover != "uncoated"
        && !cover.get("coated").is_some_and(is_scalar_object)
    {
        return Err("cross_section.cover must be 'uncoated' or contain a cross_section.cover.coated object with scalar fields");
    }
    Ok(())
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
    validate_trial(request.topology, &request.trial())?;
    let cover_given = request.cover_height_nm.is_some() || request.cover_dk_millionths.is_some();
    if (cover_given || request.uncoated) && !request.topology.is_surface() {
        return Err(CommandError::InvalidParams(
            "cover_height_nm, cover_dk_millionths and uncoated apply only to surface_microstrip and edge_coupled_microstrip".into(),
        ));
    }
    if cover_given && request.uncoated {
        return Err(CommandError::InvalidParams("uncoated cannot be combined with cover_height_nm or cover_dk_millionths".into()));
    }
    validate_cover_values("cover_height_nm", request.cover_height_nm, "cover_dk_millionths", request.cover_dk_millionths)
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
pub(super) fn copper_stratum_index(setup: &BoardSetup, layer_id: Uuid) -> Option<usize> {
    setup.stackup().strata.iter().position(|stratum| matches!(stratum, Stratum::Copper { layer, .. } if *layer == layer_id))
}

struct ReferenceSpan {
    gap_index: usize,
    reference_layer: Uuid,
    side: ReferenceSide,
}

/// Resolve each adjacent reference gap without crossing a copper stratum or discarding stack geometry.
/// Returns `InvalidParams` when a layer UUID is not a copper stratum on the board, and records
/// stack-order or geometry mismatches in `unsupported_reasons`.
fn reference_spans_for_request(
    setup: &BoardSetup,
    request: &ImpedanceRequest,
    unsupported_reasons: &mut Vec<String>,
) -> Result<Vec<ReferenceSpan>, CommandError> {
    let Some(signal_idx) = copper_stratum_index(setup, request.signal_layer) else {
        return Err(CommandError::InvalidParams("signal_layer is not a copper stratum in the board stackup".into()));
    };
    let mut ref_indices = Vec::with_capacity(request.reference_layers.len());
    for &reference in &request.reference_layers {
        let Some(index) = copper_stratum_index(setup, reference) else {
            return Err(CommandError::InvalidParams("reference_layers contains a layer that is not a copper stratum in the board stackup".into()));
        };
        ref_indices.push((index, reference));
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
        unsupported_reasons.push(detail.to_owned());
        return Ok(Vec::new());
    }
    if request.topology == Topology::EmbeddedMicrostrip {
        unsupported_reasons.push("embedded microstrip requires modelling the dielectric on the non-reference side of the signal".to_owned());
        return Ok(Vec::new());
    }

    let mut spans = Vec::with_capacity(ref_indices.len());
    let span_msg = "a reference span must contain exactly one dielectric gap and no intervening copper";
    for (index, reference_layer) in ref_indices {
        let low = signal_idx.min(index);
        let high = signal_idx.max(index);
        if let [Stratum::Dielectric { .. }] = &strata[low + 1..high] {
            let side = if index < signal_idx { ReferenceSide::Front } else { ReferenceSide::Back };
            spans.push(ReferenceSpan { gap_index: low + 1, reference_layer, side });
        } else if !unsupported_reasons.iter().any(|reason| reason == span_msg) {
            unsupported_reasons.push(span_msg.to_owned());
        }
    }
    Ok(spans)
}

/// Inspect one dielectric stratum for thickness, pinned material reference and explicit Dk report.
fn inspect_dielectric_gap(
    setup: &BoardSetup,
    span: ReferenceSpan,
    selector: &DielectricSelector,
    unresolved: &mut Vec<UnresolvedInput>,
) -> Option<ResolvedDielectricGap> {
    let Stratum::Dielectric { id, construction, thickness_nm, thickness_tolerance_nm, .. } = &setup.stackup().strata[span.gap_index] else {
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
        thickness_tolerance_nm: *thickness_tolerance_nm,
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

/// The method block as reported: the solver's block with the interface's cover rule. Range
/// membership is cleared here, because it belongs to one evaluated section and only the solver's
/// answer for that section may set it.
fn reported_method(solver: &dyn ImpedanceSolver, topology: Topology) -> MethodBlock {
    let mut method = solver.method();
    if topology.requires_two_references() {
        "not applicable: buried".clone_into(&mut method.cover_rule);
    } else {
        LAMINATE_TO_COVER_RULE.clone_into(&mut method.cover_rule);
    }
    method.validity.in_range = None;
    method
}

/// Construct a `missing_input` result carrying provenance, human-readable reasons, structured causes
/// and no `estimate` or `cross_section`.
fn missing_input_result(
    topology: Topology,
    trial: Trial,
    solver: &dyn ImpedanceSolver,
    inputs: ProvenanceInputs,
    missing_inputs: Vec<UnresolvedInput>,
) -> ImpedanceResult {
    let status = CalculationStatus::MissingInput;
    let (unverified, label) = status.label();
    let reasons = missing_inputs.iter().map(|item| item.detail.clone()).collect();
    ImpedanceResult {
        version: REPORT_VERSION,
        board: None,
        status,
        reasons,
        unverified,
        label: label.to_owned(),
        topology,
        inputs,
        method: reported_method(solver, topology),
        requested_model: None,
        estimate: None,
        cross_section: None,
        section_source: SectionSource::BoardStackup,
        trial,
        missing_inputs,
    }
}

/// Construct an `unsupported` result for stack geometry the interface cannot model, carrying
/// provenance, human-readable reasons and no `estimate`, `cross_section` or `missing_inputs`.
fn unsupported_stack_result(
    topology: Topology,
    trial: Trial,
    solver: &dyn ImpedanceSolver,
    inputs: ProvenanceInputs,
    reasons: Vec<String>,
) -> ImpedanceResult {
    let status = CalculationStatus::Unsupported;
    let (unverified, label) = status.label();
    ImpedanceResult {
        version: REPORT_VERSION,
        board: None,
        status,
        reasons,
        unverified,
        label: label.to_owned(),
        topology,
        inputs,
        method: reported_method(solver, topology),
        requested_model: None,
        estimate: None,
        cross_section: None,
        section_source: SectionSource::BoardStackup,
        trial,
        missing_inputs: Vec::new(),
    }
}

/// A finite, strictly positive real number.
fn positive_finite(value: Option<f64>) -> Option<f64> {
    value.filter(|number| number.is_finite() && *number > 0.)
}

/// A positive length within the board coordinate range.
fn board_length(value: Option<i64>) -> Option<i64> {
    value.filter(|nm| (1..=MAX_CENTER_NM).contains(nm))
}

/// The topology's wire name, for messages.
fn topology_name(topology: Topology) -> String {
    serde_json::to_value(topology).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Run one trial on a complete cross-section and wrap the solver's answer in the shared result
/// contract. A topology outside the method's supported structures never reaches the solver, and an
/// answer outside the method's validity range never carries an `estimate`.
fn evaluate(
    section: CrossSection,
    trial: Trial,
    solver: &dyn ImpedanceSolver,
    section_source: SectionSource,
    inputs: ProvenanceInputs,
) -> ImpedanceResult {
    let topology = section.topology;
    let mut method = reported_method(solver, topology);
    let output = if method.supported_structures.contains(&topology) {
        solver.solve(&section, &trial)
    } else {
        SolverOutput {
            status: Some(CalculationStatus::Unsupported),
            unsupported_reason: Some(format!("method '{}' does not support {}", method.name, topology_name(topology))),
            ..SolverOutput::default()
        }
    };
    let SolverOutput {
        status,
        in_range,
        z0_ohms,
        zdiff_ohms,
        even_ohms,
        odd_ohms,
        effective_dk,
        delay_ps_per_mm,
        width_nm,
        gap_nm,
        unsupported_reason,
    } = output;
    method.validity.in_range = in_range;
    method.validity.checked |= in_range.is_some();
    let (z0_ohms, zdiff_ohms, even_ohms, odd_ohms, effective_dk, delay_ps_per_mm, width_nm, gap_nm) = (
        positive_finite(z0_ohms),
        positive_finite(zdiff_ohms),
        positive_finite(even_ohms),
        positive_finite(odd_ohms),
        positive_finite(effective_dk),
        positive_finite(delay_ps_per_mm),
        board_length(width_nm),
        board_length(gap_nm),
    );
    let usable = match trial.mode {
        CalculationMode::Forward if topology.is_differential() => zdiff_ohms.is_some(),
        CalculationMode::Forward => z0_ohms.is_some(),
        CalculationMode::InverseWidth => width_nm.is_some(),
        CalculationMode::InverseGap => gap_nm.is_some(),
    };
    let (status, reasons) = match status {
        Some(CalculationStatus::Estimated | CalculationStatus::Qualified | CalculationStatus::External) if in_range == Some(false) => {
            (CalculationStatus::Unsupported, vec!["the method reported the section outside its validity range".to_owned()])
        }
        Some(status @ (CalculationStatus::Estimated | CalculationStatus::Qualified | CalculationStatus::External)) => {
            if usable {
                (status, Vec::new())
            } else {
                (CalculationStatus::Unsupported, vec!["the method returned no finite positive result for this mode".to_owned()])
            }
        }
        Some(CalculationStatus::Unsupported) => {
            (CalculationStatus::Unsupported, vec![unsupported_reason.unwrap_or_else(|| "the method gave no reason".to_owned())])
        }
        Some(CalculationStatus::MissingInput) | None => (CalculationStatus::Unsupported, vec!["the method returned no result state".to_owned()]),
    };
    let estimate = status.has_number().then_some(ImpedanceEstimate {
        z0_ohms,
        zdiff_ohms,
        even_ohms,
        odd_ohms,
        effective_dk,
        delay_ps_per_mm,
        width_nm,
        gap_nm,
    });
    let (unverified, label) = status.label();
    ImpedanceResult {
        version: REPORT_VERSION,
        board: None,
        status,
        reasons,
        unverified,
        label: label.to_owned(),
        topology,
        inputs,
        method,
        requested_model: None,
        estimate,
        cross_section: Some(section),
        section_source,
        trial,
        missing_inputs: Vec::new(),
    }
}

/// The cover provenance a request gives for a surface topology: `none` when declared uncoated,
/// otherwise `CoverInputs::from_known` carrying any request-given height/Dk with `source: request`
/// (or `source: unknown` while either value is absent). Returns `None` for buried topologies.
fn requested_cover(request: &ImpedanceRequest) -> Option<CoverInputs> {
    if !request.topology.is_surface() {
        return None;
    }
    if request.uncoated {
        return Some(CoverInputs::uncoated());
    }
    Some(CoverInputs::from_known(
        request.cover_height_nm.map(|height| (height, CoverSource::Request)),
        request.cover_dk_millionths.map(|dk| (dk, CoverSource::Request)),
        None,
    ))
}

/// Resolve the cover over a surface signal from the request, else from the stackup's solder mask
/// on that surface through [`MASK_RULE`] / [`LAMINATE_TO_COVER_RULE`]; name each missing value.
/// Also return `inputs.cover` with every known value and its source even when one value is missing.
fn resolve_cover(setup: &BoardSetup, request: &ImpedanceRequest, unresolved: &mut Vec<UnresolvedInput>) -> (Option<CoverState>, Option<CoverInputs>) {
    if request.uncoated {
        return (Some(CoverState::Uncoated), Some(CoverInputs::uncoated()));
    }
    let side = match copper_stratum_index(setup, request.signal_layer) {
        Some(0) => Side::Front,
        Some(index) if index + 1 == setup.stackup().strata.len() => Side::Back,
        // An inner signal layer is already reported as unsupported; no mask applies.
        _ => return (None, requested_cover(request)),
    };
    let side_name = if side == Side::Front { "front" } else { "back" };
    let mask = setup.solder_mask(side);
    let height = request
        .cover_height_nm
        .map(|height| (height, CoverSource::Request))
        .or_else(|| mask.map(|mask| (mask.thickness_nm, CoverSource::StackupMask)));
    let dk =
        request.cover_dk_millionths.map(|dk| (dk, CoverSource::Request)).or_else(|| mask.map(|mask| (mask.dk_millionths, CoverSource::StackupMask)));
    if height.is_none() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingCoverHeight,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: format!(
                "no cover height over the {side_name} signal: give cover_height_nm, record the {side_name} solder mask, or declare uncoated"
            ),
        });
    }
    if dk.is_none() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingCoverDk,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: format!(
                "no cover Dk over the {side_name} signal: give cover_dk_millionths, record the {side_name} solder mask, or declare uncoated"
            ),
        });
    }
    let known = CoverInputs::from_known(height, dk, mask.map(|mask| mask.thickness_nm));
    let cover = height.zip(dk).map(|((height_nm, height_source), (dk_millionths, dk_source))| {
        CoverState::Coated(Cover { height_nm, height_source, dk_millionths, dk_source })
    });
    (cover, Some(known))
}

/// Resolve a [`CrossSection`] from the board stackup once and evaluate the request's trial on it.
///
/// Missing stackup setup, missing copper/dielectric thickness, missing or ambiguous Dk reports,
/// mixed-ply dielectric gaps with no combining rule and a missing cover height or Dk over a surface
/// signal return `CalculationStatus::MissingInput` with `reasons`, structured `missing_inputs`,
/// `inputs` provenance (including any known cover value and its source), and no `estimate` or
/// `cross_section`. Unknown copper layer UUIDs return `CommandError::InvalidParams`. Stack
/// geometries the interface cannot model (wrong layer order for the topology, reference spans
/// crossing copper, embedded microstrip, or unequal heights for symmetric stripline) return
/// `CalculationStatus::Unsupported` with `reasons`, no `estimate`, no `cross_section` and no
/// solver call. A complete result carries the cross-section; pass it to
/// [`calculate_cross_section`] to try another width or gap without resolving the stackup again.
/// The supplied solver determines the method; the optional request preference is reported
/// separately and never selects the solver.
pub fn calculate_impedance(
    setup: Option<&BoardSetup>,
    request: &ImpedanceRequest,
    solver: &dyn ImpedanceSolver,
) -> Result<ImpedanceResult, CommandError> {
    validate_request(request)?;
    let trial = request.trial();
    let mut unresolved = Vec::new();
    let Some(setup) = setup else {
        let inputs = ProvenanceInputs {
            height_nm: (!request.topology.requires_two_references()).then(LengthInput::unknown),
            copper_thickness_nm: LengthInput::unknown(),
            substrate_dk: DkInput::unknown(Some("board has no initialized stackup setup".to_owned())),
            cover: requested_cover(request),
            signal_layer: Some(request.signal_layer),
            reference_layers: request.reference_layers.clone(),
            strata_ids: Vec::new(),
            dielectric_gaps: Vec::new(),
            selector: Some(request.selector.clone()),
        };
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingBoardSetup,
            stratum_id: None,
            material: None,
            detail: "board has no initialized stackup setup".to_owned(),
        });
        let mut result = missing_input_result(request.topology, trial, solver, inputs, unresolved);
        result.requested_model.clone_from(&request.model);
        return Ok(result);
    };

    let mut unsupported_reasons = Vec::new();
    let spans = reference_spans_for_request(setup, request, &mut unsupported_reasons)?;

    let signal_copper = setup.copper(request.signal_layer);
    let signal_copper_finished = signal_copper.and_then(|facts| facts.finished);
    let signal_copper_thickness_nm = signal_copper_finished.map(|t| t.thickness_nm);
    let signal_copper_tolerance_nm = signal_copper_finished.and_then(|t| t.tolerance_nm);
    let signal_copper_basis = signal_copper_finished.and_then(|t| t.basis);
    if signal_copper.is_some() && signal_copper_thickness_nm.is_none() {
        unresolved.push(UnresolvedInput {
            kind: UnresolvedReason::MissingCopperThickness,
            stratum_id: Some(request.signal_layer),
            material: None,
            detail: "signal copper stratum omits finished thickness_nm".to_owned(),
        });
    }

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
        unsupported_reasons
            .push("symmetric stripline requires equal signal-to-reference heights; use asymmetric_stripline for unequal heights".to_owned());
    }

    let mut resolved_dk: Option<u32> = None;
    let mut dk_mixed = false;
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
                    dk_mixed = true;
                    break;
                }
                Some(_) => {}
            }
        }
    }

    let effective_dk = if !dk_mixed
        && unresolved.iter().all(|item| {
            !matches!(
                item.kind,
                UnresolvedReason::MissingDielectricConstruction
                    | UnresolvedReason::MissingMaterialReference
                    | UnresolvedReason::MissingDielectricReport
                    | UnresolvedReason::MissingDkValue
                    | UnresolvedReason::DielectricSelectorRequired
                    | UnresolvedReason::AmbiguousDielectricReport
                    | UnresolvedReason::MixedPlyNoCombiningRule
            )
        }) {
        resolved_dk
    } else {
        None
    };
    let (cover, cover_inputs) = if request.topology.is_surface() { resolve_cover(setup, request, &mut unresolved) } else { (None, None) };
    let height_nm = (!request.topology.requires_two_references()).then(|| match dielectric_gaps.as_slice() {
        [gap] => match gap.thickness_nm {
            Some(value) => LengthInput::from_stackup(value, gap.thickness_tolerance_nm, None, Some(gap.stratum_id)),
            None => LengthInput::unknown(),
        },
        _ => LengthInput::unknown(),
    });
    let copper_thickness_nm = match signal_copper_thickness_nm {
        Some(value) => LengthInput::from_stackup(value, signal_copper_tolerance_nm, signal_copper_basis, None),
        None => LengthInput::unknown(),
    };
    let substrate_dk = match effective_dk {
        Some(dk) => {
            let first = dielectric_gaps.first();
            let same_material = dielectric_gaps.iter().all(|gap| gap.material_refs == first.map(|g| g.material_refs.as_slice()).unwrap_or(&[]));
            DkInput {
                dk_millionths: Some(dk),
                source: "stackup".to_owned(),
                material: same_material.then(|| first.and_then(|gap| gap.material_refs.first().copied())).flatten(),
                report_index: (dielectric_gaps.len() == 1).then(|| first.and_then(|gap| gap.report_index)).flatten(),
                frequency_hz: (dielectric_gaps.len() == 1).then(|| first.and_then(|gap| gap.frequency_hz)).flatten(),
                basis: (dielectric_gaps.len() == 1).then(|| first.and_then(|gap| gap.basis)).flatten(),
                reason: None,
            }
        }
        None => {
            let dk_reason = unresolved
                .iter()
                .find(|item| {
                    matches!(
                        item.kind,
                        UnresolvedReason::MissingDielectricConstruction
                            | UnresolvedReason::MissingMaterialReference
                            | UnresolvedReason::MissingDielectricReport
                            | UnresolvedReason::MissingDkValue
                            | UnresolvedReason::DielectricSelectorRequired
                            | UnresolvedReason::AmbiguousDielectricReport
                            | UnresolvedReason::MixedPlyNoCombiningRule
                    )
                })
                .map(|item| item.detail.clone());
            DkInput::unknown(dk_reason)
        }
    };
    let provenance = ProvenanceInputs {
        height_nm,
        copper_thickness_nm,
        substrate_dk,
        cover: cover_inputs,
        signal_layer: Some(request.signal_layer),
        reference_layers: request.reference_layers.clone(),
        strata_ids,
        dielectric_gaps,
        selector: Some(request.selector.clone()),
    };

    if !unsupported_reasons.is_empty() {
        let mut result = unsupported_stack_result(request.topology, trial, solver, provenance, unsupported_reasons);
        result.requested_model.clone_from(&request.model);
        return Ok(result);
    }

    let reference_spans: Option<Vec<_>> =
        provenance.dielectric_gaps.iter().map(|gap| Some(CrossSectionSpan { side: gap.side, dielectric_thickness_nm: gap.thickness_nm? })).collect();
    let complete = (signal_copper_thickness_nm, reference_spans, effective_dk, cover.is_some() == request.topology.is_surface());
    let (Some(signal_copper_thickness_nm), Some(reference_spans), Some(dk_millionths), true) = complete else {
        if unresolved.is_empty() {
            unresolved.push(UnresolvedInput {
                kind: UnresolvedReason::MissingDielectricReport,
                stratum_id: None,
                material: None,
                detail: "stackup did not yield complete copper thickness, dielectric thickness and Dk".to_owned(),
            });
        }
        let mut result = missing_input_result(request.topology, trial, solver, provenance, unresolved);
        result.requested_model.clone_from(&request.model);
        return Ok(result);
    };
    if !unresolved.is_empty() {
        let mut result = missing_input_result(request.topology, trial, solver, provenance, unresolved);
        result.requested_model.clone_from(&request.model);
        return Ok(result);
    }

    let section = CrossSection { topology: request.topology, signal_copper_thickness_nm, dk_millionths, reference_spans, cover };
    let mut result = evaluate(section, trial, solver, SectionSource::BoardStackup, provenance);
    result.requested_model.clone_from(&request.model);
    Ok(result)
}

/// Evaluate one trial on a confirmed cross-section, with no project, session or stackup.
///
/// This is the "vary one input" step: pass the [`CrossSection`] a previous result returned (or
/// one built by hand) and a new [`Trial`]. An incomplete or inconsistent cross-section is refused
/// naming the field; nothing is defaulted.
pub fn calculate_cross_section(section: &CrossSection, trial: &Trial, solver: &dyn ImpedanceSolver) -> Result<ImpedanceResult, CommandError> {
    validate_cross_section(section)?;
    validate_trial(section.topology, trial)?;
    let inputs = ProvenanceInputs::from_cross_section(section);
    Ok(evaluate(section.clone(), trial.clone(), solver, SectionSource::Request, inputs))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandParams {
    #[serde(default)]
    board: Option<String>,
    #[serde(default)]
    signal_layer: Option<Uuid>,
    #[serde(default)]
    reference_layers: Option<Vec<Uuid>>,
    #[serde(default)]
    topology: Option<Topology>,
    #[serde(default)]
    cross_section: Option<CrossSection>,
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
    selector: Option<DielectricSelector>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    cover_height_nm: Option<i64>,
    #[serde(default)]
    cover_dk_millionths: Option<u32>,
    #[serde(default)]
    uncoated: Option<bool>,
}

impl Session {
    /// Execute read-only `pcb.calculate_impedance` without mutating the project or history: resolve
    /// the cross-section from the board stackup, or evaluate a caller's `cross_section` as given.
    /// Refuse positional inputs even when called without catalog validation.
    pub(crate) fn board_calculate_impedance(&self, params: &Value) -> Result<Value, CommandError> {
        if !params.is_object() {
            return Err(CommandError::InvalidParams("expected an object of impedance parameters".into()));
        }
        if let Some(section) = params.get("cross_section") {
            check_cross_section_param(section).map_err(|message| CommandError::InvalidParams(message.into()))?;
        }
        if let Some(selector) = params.get("selector") {
            check_selector_shape(selector).map_err(|message| CommandError::InvalidParams(message.into()))?;
        }
        let parsed: CommandParams =
            serde_json::from_value(params.clone()).map_err(|error| CommandError::InvalidParams(format!("invalid impedance parameters: {error}")))?;
        let project = self.open_project()?;
        let target = project.resolve_board(parsed.board.as_deref())?;
        let trial = Trial {
            mode: parsed.mode,
            width_nm: parsed.width_nm,
            gap_nm: parsed.gap_nm,
            target_z0_milliohm: parsed.target_z0_milliohm,
            target_zdiff_milliohm: parsed.target_zdiff_milliohm,
        };
        let mut result = if let Some(section) = parsed.cross_section {
            let stack_fields = [
                ("signal_layer", parsed.signal_layer.is_some()),
                ("reference_layers", parsed.reference_layers.is_some()),
                ("topology", parsed.topology.is_some()),
                ("selector", parsed.selector.is_some()),
                ("cover_height_nm", parsed.cover_height_nm.is_some()),
                ("cover_dk_millionths", parsed.cover_dk_millionths.is_some()),
                ("uncoated", parsed.uncoated.is_some()),
            ];
            debug_assert!(stack_fields.iter().map(|(name, _)| *name).eq(STACK_INPUTS));
            if let Some((name, _)) = stack_fields.iter().find(|(_, given)| *given) {
                return Err(CommandError::InvalidParams(format!(
                    "{name} cannot be combined with cross_section, which already fixes the stack inputs"
                )));
            }
            let mut result = calculate_cross_section(&section, &trial, command_solver(section.topology))?;
            result.requested_model = parsed.model;
            result
        } else {
            let required = |name: &str| CommandError::InvalidParams(format!("{name} is required unless cross_section is given"));
            let request = ImpedanceRequest {
                signal_layer: parsed.signal_layer.ok_or_else(|| required("signal_layer"))?,
                reference_layers: parsed.reference_layers.ok_or_else(|| required("reference_layers"))?,
                topology: parsed.topology.ok_or_else(|| required("topology"))?,
                mode: trial.mode,
                width_nm: trial.width_nm,
                gap_nm: trial.gap_nm,
                target_z0_milliohm: trial.target_z0_milliohm,
                target_zdiff_milliohm: trial.target_zdiff_milliohm,
                selector: parsed.selector.unwrap_or_default(),
                model: parsed.model,
                cover_height_nm: parsed.cover_height_nm,
                cover_dk_millionths: parsed.cover_dk_millionths,
                uncoated: parsed.uncoated.unwrap_or(false),
            };
            let hatched = project.board_view(target).is_some_and(|view| hatched_below(view, &request));
            let solver: &dyn ImpedanceSolver =
                if hatched { &SurfaceMicrostrip { hatched_reference: true } } else { command_solver(request.topology) };
            let mut result = calculate_impedance(project.board_setup(), &request, solver)?;
            if hatched {
                if matches!(result.status, CalculationStatus::MissingInput) {
                    // Supplying what is missing would only lead to this refusal, so give it now.
                    let reasons = vec![microstrip::HATCHED_REFERENCE.to_owned()];
                    let mut refusal = unsupported_stack_result(result.topology, result.trial, solver, result.inputs, reasons);
                    refusal.method.validity.checked = true;
                    refusal.method.validity.in_range = Some(false);
                    refusal.requested_model = result.requested_model;
                    result = refusal;
                }
                // A section can't say its plane is hatched, so another trial of it would get a number.
                result.cross_section = None;
            }
            result
        };
        result.board = Some(target);
        Ok(json!({
            "revision": self.revision(),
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
