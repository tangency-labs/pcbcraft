//! Read-only library checks: typed findings over exactly authored pad occurrences, package maps
//! and the contacts of symbol units.
//!
//! Strict loaders, editors and publication keep refusing every structural defect reported here.
//! The check only explains one: it decodes the transported documents structurally, keeps every
//! authored pad in its authored order without deduplication, and reports each defect with its
//! measured value, limit and basis. Annular-ring and paste area-ratio rules measure pads the
//! native format accepts and cite the standard clause their limit comes from. It writes no file,
//! changes no project and records no history step.
mod assignments;
mod budget;
mod listing;
mod paste;

use super::{
    parse_manifest, parse_symbol,
    parts::{Package, PartDefinition, PartFormatError, Reference},
    sources::{Catalog, Documents, MAX_FILE_BYTES, MAX_FILES, check_documents},
};
use crate::CommandError;
use crate::{
    authoring::{Item, Kind, Primitive},
    board::{
        definition::{CircularNpth, CopperBinding, FootprintDefinition, MAX_MECHANICAL_HOLES, MAX_OFFSET_NM, PadShape, RectPad},
        fabrication::opening_area::{self, Area},
        geometry::Contour,
        pad_process::Process,
        padstack::{LandGeometry, LayerFeature},
    },
    part_authoring::Record,
    persistence::reject_duplicate_json_keys,
    schematic::{ElectricalType, Point, SymbolDefinition},
};
pub use assignments::{PadLabels, TerminalMapping};
use budget::{Budget, MAX_REPORT_BYTES, MAX_WORK};
use listing::{Listing, SubjectKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, atomic::AtomicBool},
};

/// Report typed findings for transported documents and optional drafts without changing anything.
pub const CHECK: &str = "library.check";
/// Pads in one captured footprint, the native format's own limit; also the most distinct pads,
/// pads per terminal, or unconnected pads in one captured package.
pub const MAX_PADS: usize = crate::board::definition::MAX_PADS;
/// Packages in one captured part, the part draft limit.
pub const MAX_PACKAGES: usize = 64;
/// Terminals mapped in one captured package, the symbol terminal limit.
pub const MAX_PACKAGE_TERMINALS: usize = super::MAX_TERMINALS;
/// Non-plated holes in one captured footprint, the native format's own limit.
pub const MAX_HOLES: usize = MAX_MECHANICAL_HOLES;
/// Minimum external annular ring of a supported (plated) hole: IPC-2221A (2003) 9.1.2, Table 9-2.
pub const MIN_PLATED_RING_NM: i64 = 50_000;
/// Minimum external annular ring of an unsupported (non-plated) hole: IPC-2221A (2003) 9.1.2,
/// Table 9-2.
pub const MIN_NON_PLATED_RING_NM: i64 = 150_000;
/// Lowest stencil area ratio for complete paste release, in thousandths: IPC-7525 (May 2000)
/// 3.2.1.1 gives more than 0.66 as the general design guide.
pub const MIN_AREA_RATIO_PER_MILLE: i64 = 660;
/// Stencil foil the area ratio is measured on: 0.125 mm, inside the IPC-7525 (May 2000) Table 1
/// thickness ranges for 0.5 mm pitch QFP, 0402, 0201 and fine-pitch BGA apertures.
pub const STENCIL_FOIL_NM: i64 = 125_000;

/// Where a captured footprint or package came from. It never names a host path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureSource {
    /// A transported native document, by its portable relative path.
    Document { path: String },
    /// The captured authoring item or part draft.
    Draft,
    /// An exact definition resolved from the session catalog.
    Catalog,
}

/// One authored pad. Occurrences stay in authored order and repeated numbers are kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PadOccurrence {
    /// Position in the native `pads` array, or the authoring primitive ID for a draft.
    pub index: u64,
    /// 1-based count among the pads with the same number, in authored order.
    pub ordinal: u16,
    /// The authored pad number.
    pub number: String,
    /// The complete authored pad, so later rules read its other fields without a new capture.
    pub pad: RectPad,
}

/// One authored non-plated hole. It is not a pad and has no number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HoleOccurrence {
    /// Position in the native `non_plated_holes` array, or the authoring primitive ID for a draft.
    pub index: u64,
    pub hole: CircularNpth,
}

/// The pads, non-plated holes and inherited process settings of one exact footprint revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FootprintCapture {
    pub reference: Reference,
    pub source: CaptureSource,
    pub pads: Vec<PadOccurrence>,
    /// Non-plated holes in authored order; a land around one has an unsupported annular ring.
    pub holes: Vec<HoleOccurrence>,
    /// Footprint-level process defaults inherited by pads without per-pad overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<Process>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub courtyard_required: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_courtyard: bool,
}

/// One package of a part with the terminals of its exact resolved symbol, kept as authored.
/// Packages share their part identity and symbol terminals. Assignments are packed in contiguous
/// buffers. Both representations serialize as the original canonical capture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageCapture {
    pub part: Arc<Reference>,
    pub package: String,
    pub source: Arc<CaptureSource>,
    pub symbol: Option<Arc<Reference>>,
    pub footprint: Reference,
    pub mapping: TerminalMapping,
    pub unconnected_pads: PadLabels,
    /// Shared logical terminals in native symbol order; empty for a part without a symbol.
    pub terminals: Arc<[String]>,
}

/// One pin position in a unit of a transported symbol where terminals that do not belong
/// together share a contact (`pcbcraft-symbol/7` and later join them electrically).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContactCapture {
    pub symbol: Reference,
    pub unit: String,
    /// The shared pin position, in nanometers from the symbol origin.
    pub at_nm: [i64; 2],
    /// Every terminal at the contact, in native terminal order.
    pub terminals: Vec<ContactTerminal>,
    /// How many groups the contact joins; see [`contact_groups`]. Always more than one.
    pub groups: usize,
    pub source: CaptureSource,
}

/// One terminal at a shared contact: its pin number, its name if it has one, and its type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContactTerminal {
    pub terminal: String,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
}

impl ContactTerminal {
    /// Order by the terminal's identity, then its declaration, so subjects sort without
    /// giving electrical types an order of their own.
    fn key(&self) -> (&str, Option<&str>, &'static str) {
        (&self.terminal, self.name.as_deref(), self.electrical_type.as_str())
    }
}

impl PartialOrd for ContactTerminal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ContactTerminal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

/// An immutable capture of everything one check reads. Its digest binds a report to it.
/// Construction also completes the raw findings: those that fit the report budget, in report
/// order, and a count per rule of the rest. Reporting only selects and labels them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    footprints: Vec<FootprintCapture>,
    packages: Vec<PackageCapture>,
    contacts: Vec<ContactCapture>,
    digest: String,
    findings: Vec<Finding>,
    /// Findings past the listed ones in report order, per rule.
    omitted: BTreeMap<RuleId, usize>,
    /// Paste options evaluated when constructing this capture (does not alter `digest`).
    paste_options: PasteOptions,
}

/// A capture that cannot be checked. There is no partial or clean report for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckError {
    /// The caller canceled the capture; no report is available.
    Cancelled,
    /// Invalid JSON, fields, identities or package assignments.
    Malformed { file: String, reason: String },
    /// A format the check does not read, or one that does not match the authored content.
    UnsupportedFormat { file: String, format: String },
    /// An exact reference found neither in the transported documents nor in the catalog.
    Unresolved { kind: &'static str, reference: Reference },
    /// More data than the native formats or the aggregate check budget allow.
    TooLarge { what: String, limit: usize },
    /// A severity override names no registered rule.
    UnknownRule { rule: String },
    /// A severity override lowers a required rule below its floor.
    BelowFloor { rule: String, floor: Severity },
    /// The rule set registers one identity more than once.
    DuplicateRule { rule: String },
}

impl std::fmt::Display for CheckError {
    /// One line naming the file or reference, for command errors.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Library check canceled"),
            Self::Malformed { file, reason } => write!(f, "{file}: {reason}"),
            Self::UnsupportedFormat { file, format } => write!(f, "{file}: unsupported or mismatched format {format:?}"),
            Self::Unresolved { kind, reference } => {
                write!(f, "Unresolved {kind} {}/{} revision {}", reference.library, reference.id, reference.revision)
            }
            Self::TooLarge { what, limit } => write!(f, "{what} exceeds the limit of {limit}"),
            Self::UnknownRule { rule } => write!(f, "Unknown library check rule {rule:?}"),
            Self::BelowFloor { rule, floor } => write!(f, "Rule {rule} is required and cannot be set below {}", floor.id()),
            Self::DuplicateRule { rule } => write!(f, "Library check rule {rule:?} is registered more than once"),
        }
    }
}

impl std::error::Error for CheckError {}

/// Stable rule identities. Their declaration order is the report order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum RuleId {
    /// One footprint has more than one pad with the same number.
    #[serde(rename = "pad.number.repeated")]
    PadNumberRepeated,
    /// A symbol terminal has no pad in a package map.
    #[serde(rename = "package.terminal.unmapped")]
    PackageTerminalUnmapped,
    /// A footprint pad on a package with a symbol is neither mapped nor explicitly unconnected.
    #[serde(rename = "package.pad.unaccounted")]
    PackagePadUnaccounted,
    /// A package names a pad number its footprint does not have.
    #[serde(rename = "package.pad.not_in_footprint")]
    PackagePadNotInFootprint,
    /// A package assigns the same pad number more than once.
    #[serde(rename = "package.pad.repeated")]
    PackagePadRepeated,
    /// A plated through-hole land leaves less copper around its drill or slot than the minimum ring.
    #[serde(rename = "pad.annular_ring.plated")]
    PadAnnularRingPlated,
    /// A land around a non-plated hole leaves less copper around it than the minimum ring.
    #[serde(rename = "hole.annular_ring.non_plated")]
    HoleAnnularRingNonPlated,
    /// A resolved paste aperture has too little opening area relative to its stencil wall area.
    #[serde(rename = "pad.paste.area_ratio")]
    PadPasteAreaRatio,
    /// Terminals with different names or different electrical types share one contact of a
    /// symbol unit, so every net that touches the contact joins them.
    #[serde(rename = "symbol.contact.mixed")]
    SymbolContactMixed,
    /// A footprint requires a courtyard, has pads and draws no courtyard outline.
    #[serde(rename = "footprint.courtyard.missing")]
    FootprintCourtyardMissing,
    /// An exposed component-side pad has total paste coverage outside the configured band.
    #[serde(rename = "paste.pad.coverage")]
    PastePadCoverage,
}

impl RuleId {
    /// The stable text identity used in reports.
    pub fn id(self) -> &'static str {
        match self {
            Self::PadNumberRepeated => "pad.number.repeated",
            Self::PackageTerminalUnmapped => "package.terminal.unmapped",
            Self::PackagePadUnaccounted => "package.pad.unaccounted",
            Self::PackagePadNotInFootprint => "package.pad.not_in_footprint",
            Self::PackagePadRepeated => "package.pad.repeated",
            Self::PadAnnularRingPlated => "pad.annular_ring.plated",
            Self::HoleAnnularRingNonPlated => "hole.annular_ring.non_plated",
            Self::PadPasteAreaRatio => "pad.paste.area_ratio",
            Self::SymbolContactMixed => "symbol.contact.mixed",
            Self::FootprintCourtyardMissing => "footprint.courtyard.missing",
            Self::PastePadCoverage => "paste.pad.coverage",
        }
    }

    /// Repetition rules allow at most one, presence rules require at least one, ring limits
    /// are inclusive, and the paste ratio must exceed its limit. Configurable paste rules
    /// supply per-finding limits from [`PasteOptions`] through [`Finding::with_limit`].
    fn limit(self) -> Limit {
        let (value, unit, comparator) = match self {
            Self::PadNumberRepeated | Self::PackagePadRepeated | Self::SymbolContactMixed => (1, Unit::Count, Comparator::Max),
            Self::PackageTerminalUnmapped | Self::PackagePadUnaccounted | Self::PackagePadNotInFootprint | Self::FootprintCourtyardMissing => {
                (1, Unit::Count, Comparator::Min)
            }
            Self::PadAnnularRingPlated => (MIN_PLATED_RING_NM, Unit::Nm, Comparator::Min),
            Self::HoleAnnularRingNonPlated => (MIN_NON_PLATED_RING_NM, Unit::Nm, Comparator::Min),
            Self::PadPasteAreaRatio => (MIN_AREA_RATIO_PER_MILLE, Unit::PerMille, Comparator::ExclusiveMin),
            Self::PastePadCoverage => (i64::from(DEFAULT_COVERAGE_MAX_PPM), Unit::Ppm, Comparator::Max),
        };
        Limit { value, unit, comparator }
    }

    /// The project rule or the standard clause each check enforces, with the edition in our pack.
    fn basis(self) -> Basis {
        match self {
            Self::PadNumberRepeated => Basis::ProjectRule { doc: "docs/libraries/footprint-schema.md", section: "Semantic validation" },
            Self::FootprintCourtyardMissing => {
                Basis::ProjectRule { doc: "docs/libraries/footprint-schema.md", section: "Courtyard heights and required courtyards" }
            }
            Self::PastePadCoverage => Basis::ProjectRule { doc: "docs/libraries/footprint-schema.md", section: "Paste coverage" },
            Self::PackageTerminalUnmapped | Self::PackagePadUnaccounted | Self::PackagePadNotInFootprint | Self::PackagePadRepeated => {
                Basis::ProjectRule { doc: "docs/libraries/part-schema.md", section: "Package maps" }
            }
            Self::PadAnnularRingPlated => Basis::Standard {
                doc: "IPC-2221A",
                edition: "2003",
                clause: "9.1.2",
                table: Some("9-2"),
                condition: "external layer, supported (plated) hole",
            },
            Self::HoleAnnularRingNonPlated => Basis::Standard {
                doc: "IPC-2221A",
                edition: "2003",
                clause: "9.1.2",
                table: Some("9-2"),
                condition: "external layer, unsupported (non-plated) hole",
            },
            Self::PadPasteAreaRatio => Basis::Standard {
                doc: "IPC-7525",
                edition: "May 2000",
                clause: "3.2.1.1",
                table: None,
                condition: "resolved paste aperture on a 0.125 mm foil (Table 1 thickness range)",
            },
            Self::SymbolContactMixed => Basis::ProjectRule { doc: "docs/libraries/symbol-schema.md", section: "Identity and ownership" },
        }
    }
}

/// How much a finding matters. Declared from least to most severe, so severities compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Worth knowing; never sets [`Report::blocks_publish`].
    Info,
    /// Worth fixing; never sets [`Report::blocks_publish`].
    Warning,
    /// Sets [`Report::blocks_publish`] when its rule runs at publish. The report only describes
    /// publication; publication validates on its own and never reads it.
    Error,
}

impl Severity {
    /// The stable text identity used in reports and parameters.
    pub fn id(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// Where in an item's life a check runs: while editing, before publication or before placement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    Edit,
    Publish,
    Place,
}

/// Every stage, for rules that always run.
const ALL_STAGES: &[Stage] = &[Stage::Edit, Stage::Publish, Stage::Place];

/// The lowest severity an override may give a required rule.
const REQUIRED_FLOOR: Severity = Severity::Warning;

/// Maximum number of severity overrides supplied to the command.
pub(crate) const MAX_SEVERITY_OVERRIDES: usize = 64;

/// One registered rule: its identity, its default severity, the stages it runs at and whether an
/// override may lower it below [`REQUIRED_FLOOR`]. Rules are found by their text identity, so a
/// rule set can grow without changing how overrides or reports name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub id: RuleId,
    pub severity: Severity,
    pub stages: &'static [Stage],
    pub required: bool,
}

impl Rule {
    /// Required rules may not be overridden below the shared floor.
    fn accepts_override(self, severity: Severity) -> bool {
        !self.required || severity >= REQUIRED_FLOOR
    }
}

/// Default minimum paste coverage for exposed pads (50% = 500,000 ppm). Project default, not a standard.
pub const DEFAULT_COVERAGE_MIN_PPM: u32 = 500_000;
/// Default maximum paste coverage for exposed pads (80% = 800,000 ppm). Project default, not a standard.
pub const DEFAULT_COVERAGE_MAX_PPM: u32 = 800_000;
/// Default stencil foil thickness (0.125 mm = 125,000 nm; IPC-7525 Table 1 range).
pub const DEFAULT_STENCIL_THICKNESS_NM: u32 = STENCIL_FOIL_NM as u32;
/// Default minimum stencil aperture area ratio in thousandths (0.660 = 660; IPC-7525 §3.2.1.1).
pub const DEFAULT_AREA_RATIO_MIN_PER_MILLE: u32 = MIN_AREA_RATIO_PER_MILLE as u32;
/// Smallest accepted stencil thickness (10 µm = 10,000 nm).
pub const MIN_STENCIL_THICKNESS_NM: u32 = 10_000;
/// Largest accepted stencil thickness (1 mm = 1,000,000 nm).
pub const MAX_STENCIL_THICKNESS_NM: u32 = 1_000_000;
/// Largest accepted coverage limit (1,000% = 10,000,000 ppm).
pub const MAX_COVERAGE_PPM: u32 = 10_000_000;
/// Smallest accepted minimum area ratio (0.001 = 1 per mille).
pub const MIN_AREA_RATIO_PER_MILLE_LIMIT: u32 = 1;
/// Largest accepted minimum area ratio (10.000 = 10,000 per mille).
pub const MAX_AREA_RATIO_PER_MILLE_LIMIT: u32 = 10_000;
/// Maximum number of footprint entries in `paste.exposed_pads`.
pub(crate) const MAX_EXPOSED_PAD_FOOTPRINTS: usize = 256;
/// Maximum number of pad numbers listed for one footprint in `paste.exposed_pads`.
pub(crate) const MAX_EXPOSED_PADS_PER_FOOTPRINT: usize = 64;

/// Configurable thresholds and exposed-pad selection for the paste checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PasteOptions {
    /// Minimum allowed total paste coverage for an exposed pad, in ppm (default 500,000 = 50%).
    pub coverage_min_ppm: u32,
    /// Maximum allowed total paste coverage for an exposed pad, in ppm (default 800,000 = 80%).
    pub coverage_max_ppm: u32,
    /// Stencil thickness used for aperture area-ratio checks, in nm (default 125,000 = 0.125 mm).
    pub stencil_thickness_nm: u32,
    /// Strict minimum stencil aperture area ratio in thousandths (default 660 = > 0.660; IPC-7525 §3.2.1.1).
    pub area_ratio_min_per_mille: u32,
    /// Optional explicit map from footprint ID (or `library/id`) to exposed pad numbers, overriding the largest-pad heuristic.
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub exposed_pads: Option<BTreeMap<String, Vec<String>>>,
}

impl Default for PasteOptions {
    fn default() -> Self {
        Self {
            coverage_min_ppm: DEFAULT_COVERAGE_MIN_PPM,
            coverage_max_ppm: DEFAULT_COVERAGE_MAX_PPM,
            stencil_thickness_nm: DEFAULT_STENCIL_THICKNESS_NM,
            area_ratio_min_per_mille: DEFAULT_AREA_RATIO_MIN_PER_MILLE,
            exposed_pads: None,
        }
    }
}

impl PasteOptions {
    /// Validate numeric bounds and exposed-pad map shape before evaluating any footprint.
    pub(crate) fn validate(&self) -> Result<(), CheckError> {
        let malformed = |reason: String| CheckError::Malformed { file: "paste".into(), reason };
        if self.coverage_min_ppm >= self.coverage_max_ppm || self.coverage_max_ppm > MAX_COVERAGE_PPM {
            return Err(malformed(format!(
                "coverage_min_ppm ({}) must be less than coverage_max_ppm ({}) and at most {MAX_COVERAGE_PPM}",
                self.coverage_min_ppm, self.coverage_max_ppm
            )));
        }
        if !(MIN_STENCIL_THICKNESS_NM..=MAX_STENCIL_THICKNESS_NM).contains(&self.stencil_thickness_nm) {
            return Err(malformed(format!(
                "stencil_thickness_nm ({}) must be between {MIN_STENCIL_THICKNESS_NM} and {MAX_STENCIL_THICKNESS_NM}",
                self.stencil_thickness_nm
            )));
        }
        if !(MIN_AREA_RATIO_PER_MILLE_LIMIT..=MAX_AREA_RATIO_PER_MILLE_LIMIT).contains(&self.area_ratio_min_per_mille) {
            return Err(malformed(format!(
                "area_ratio_min_per_mille ({}) must be between {MIN_AREA_RATIO_PER_MILLE_LIMIT} and {MAX_AREA_RATIO_PER_MILLE_LIMIT}",
                self.area_ratio_min_per_mille
            )));
        }
        if let Some(map) = &self.exposed_pads {
            if map.len() > MAX_EXPOSED_PAD_FOOTPRINTS {
                return Err(CheckError::TooLarge { what: "paste.exposed_pads footprints".into(), limit: MAX_EXPOSED_PAD_FOOTPRINTS });
            }
            for (footprint, pads) in map {
                if footprint.is_empty() || footprint.len() > 129 {
                    return Err(malformed(format!("invalid footprint key {footprint:?} in exposed_pads")));
                }
                if pads.len() > MAX_EXPOSED_PADS_PER_FOOTPRINT {
                    return Err(CheckError::TooLarge { what: format!("paste.exposed_pads[{footprint:?}]"), limit: MAX_EXPOSED_PADS_PER_FOOTPRINT });
                }
                for pad in pads {
                    if pad.is_empty() || pad.len() > 64 {
                        return Err(malformed(format!("invalid pad number {pad:?} for footprint {footprint:?} in exposed_pads")));
                    }
                }
            }
        }
        Ok(())
    }

    /// How exposed pads were identified for this run.
    fn exposed_pad_basis(&self) -> &'static str {
        if self.exposed_pads.is_some() { "explicit" } else { "largest_pad_heuristic" }
    }
}

/// Publish the optional `paste` parameter schema for `library.check`.
pub(crate) fn paste_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "coverage_min_ppm": {"type": "integer", "minimum": 0, "maximum": MAX_COVERAGE_PPM - 1},
            "coverage_max_ppm": {"type": "integer", "minimum": 1, "maximum": MAX_COVERAGE_PPM},
            "stencil_thickness_nm": {"type": "integer", "minimum": MIN_STENCIL_THICKNESS_NM, "maximum": MAX_STENCIL_THICKNESS_NM},
            "area_ratio_min_per_mille": {"type": "integer", "minimum": MIN_AREA_RATIO_PER_MILLE_LIMIT, "maximum": MAX_AREA_RATIO_PER_MILLE_LIMIT},
            "exposed_pads": {
                "type": "object",
                "maxProperties": MAX_EXPOSED_PAD_FOOTPRINTS,
                "propertyNames": {"type": "string", "minLength": 1, "maxLength": 129},
                "additionalProperties": {
                    "type": "array",
                    "maxItems": MAX_EXPOSED_PADS_PER_FOOTPRINT,
                    "items": {"type": "string", "minLength": 1, "maxLength": 64}
                }
            }
        },
        "additionalProperties": false
    })
}

/// The built-in rules, in report order. Strict loading and publication refuse each map and
/// repetition defect, so those are required errors. Annular-ring, paste area-ratio, mixed-contact,
/// courtyard and exposed-pad paste coverage limits are design guidance the native format accepts,
/// so they are warnings an override may lower or raise. Every rule runs at every stage.
pub const RULES: &[Rule] = &[
    Rule { id: RuleId::PadNumberRepeated, severity: Severity::Error, stages: ALL_STAGES, required: true },
    Rule { id: RuleId::PackageTerminalUnmapped, severity: Severity::Error, stages: ALL_STAGES, required: true },
    Rule { id: RuleId::PackagePadUnaccounted, severity: Severity::Error, stages: ALL_STAGES, required: true },
    Rule { id: RuleId::PackagePadNotInFootprint, severity: Severity::Error, stages: ALL_STAGES, required: true },
    Rule { id: RuleId::PackagePadRepeated, severity: Severity::Error, stages: ALL_STAGES, required: true },
    Rule { id: RuleId::PadAnnularRingPlated, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::HoleAnnularRingNonPlated, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::PadPasteAreaRatio, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::SymbolContactMixed, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::FootprintCourtyardMissing, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::PastePadCoverage, severity: Severity::Warning, stages: ALL_STAGES, required: false },
];

/// Publish each registered rule as an optional override, with only the severities it permits.
pub(crate) fn severity_schema() -> Value {
    let properties: serde_json::Map<String, Value> = RULES
        .iter()
        .map(|rule| {
            let allowed: Vec<_> = [Severity::Error, Severity::Warning, Severity::Info]
                .into_iter()
                .filter(|&severity| rule.accepts_override(severity))
                .map(Severity::id)
                .collect();
            (rule.id.id().to_owned(), json!({"type":"string","enum":allowed}))
        })
        .collect();
    json!({"type":"object","maxProperties":MAX_SEVERITY_OVERRIDES,"properties":properties,"additionalProperties":false})
}

/// The choices of one check run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Only rules that run at this stage report findings.
    pub stage: Stage,
    /// A severity per rule identity, replacing that rule's default for this run.
    pub severity: BTreeMap<String, Severity>,
}

impl Options {
    /// The rules of `rules` with this run's severities applied.
    ///
    /// # Errors
    /// Refuses a rule set that registers one identity twice, so an override is never validated
    /// against one rule and applied to another; an override naming no rule in `rules`; and one
    /// that sets a required rule below [`REQUIRED_FLOOR`]. A refused run has no report.
    fn resolve(&self, rules: &[Rule]) -> Result<Vec<Rule>, CheckError> {
        let mut seen = BTreeSet::new();
        if let Some(rule) = rules.iter().find(|rule| !seen.insert(rule.id)) {
            return Err(CheckError::DuplicateRule { rule: rule.id.id().to_owned() });
        }
        for (id, severity) in &self.severity {
            let rule = rules.iter().find(|rule| rule.id.id() == id).ok_or_else(|| CheckError::UnknownRule { rule: id.clone() })?;
            if !rule.accepts_override(*severity) {
                return Err(CheckError::BelowFloor { rule: id.clone(), floor: REQUIRED_FLOOR });
            }
        }
        Ok(rules.iter().map(|rule| Rule { severity: self.severity.get(rule.id.id()).copied().unwrap_or(rule.severity), ..*rule }).collect())
    }
}

/// Findings per severity in one report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub error: usize,
    pub warning: usize,
    pub info: usize,
}

/// What a finding is about. Fields are ordered so reports sort by identity before source. A
/// `Hole` names a non-plated hole by its authored index (see [`HoleOccurrence`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    Footprint { footprint: Reference, source: CaptureSource },
    Pad { footprint: Reference, number: String, source: CaptureSource },
    Terminal { part: Reference, package: String, terminal: String, source: CaptureSource },
    PackagePad { part: Reference, package: String, number: String, source: CaptureSource },
    Hole { footprint: Reference, hole: u64, number: String, source: CaptureSource },
    Contact { symbol: Reference, unit: String, at_nm: [i64; 2], terminals: Vec<ContactTerminal>, source: CaptureSource },
}

/// One authored pad occurrence named by a finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PadOccurrenceRef {
    pub index: u64,
    pub ordinal: u16,
}

/// Units of measured values. Map rules count; reported rings and area ratios are rounded down
/// to whole nanometres and thousandths, respectively; paste coverage is in parts per million.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Count,
    Nm,
    PerMille,
    /// Parts per million (1,000,000 = 100%).
    Ppm,
}

/// A measured value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Quantity {
    pub value: i64,
    pub unit: Unit,
}

/// How a measured value must compare with its limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparator {
    Max,
    Min,
    ExclusiveMin,
}

/// The required value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Limit {
    pub value: i64,
    pub unit: Unit,
    pub comparator: Comparator,
}

/// Where a rule comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Basis {
    ProjectRule {
        doc: &'static str,
        section: &'static str,
    },
    /// A published standard: document, edition, clause, optional table and the case it applies.
    Standard {
        doc: &'static str,
        edition: &'static str,
        clause: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        table: Option<&'static str>,
        condition: &'static str,
    },
}

/// One defect with its measured value, limit and basis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule: RuleId,
    /// The rule's severity in the run that produced this finding.
    pub severity: Severity,
    pub subject: Subject,
    /// Every footprint occurrence involved, in authored order; empty when none exists.
    pub occurrences: Vec<PadOccurrenceRef>,
    pub measured: Quantity,
    pub limit: Limit,
    pub basis: Basis,
}

impl Finding {
    /// A counting finding. The limit and basis come from the rule.
    fn new(rule: RuleId, subject: Subject, measured: usize, occurrences: Vec<PadOccurrenceRef>) -> Self {
        Self::measured(rule, subject, i64::try_from(measured).unwrap_or(i64::MAX), occurrences)
    }

    /// Fill the unit, limit and basis from the rule, so one rule cannot report two limits. The
    /// severity starts as an error and the run sets it from its resolved rule.
    fn measured(rule: RuleId, subject: Subject, value: i64, occurrences: Vec<PadOccurrenceRef>) -> Self {
        let limit = rule.limit();
        Self { rule, severity: Severity::Error, subject, occurrences, measured: Quantity { value, unit: limit.unit }, limit, basis: rule.basis() }
    }

    /// A numeric finding with a per-run limit (configured through [`PasteOptions`]).
    fn with_limit(rule: RuleId, subject: Subject, measured: Quantity, limit: Limit, occurrences: Vec<PadOccurrenceRef>) -> Self {
        Self::with_limit_and_basis(rule, subject, measured, limit, rule.basis(), occurrences)
    }

    /// A numeric finding with a per-run limit and basis condition.
    fn with_limit_and_basis(
        rule: RuleId,
        subject: Subject,
        measured: Quantity,
        limit: Limit,
        basis: Basis,
        occurrences: Vec<PadOccurrenceRef>,
    ) -> Self {
        Self { rule, severity: Severity::Error, subject, occurrences, measured, limit, basis }
    }
}

/// The findings for one exact capture, in deterministic order. A report lists the longest
/// prefix of its findings, in report order, whose estimated compact size fits the 4 MiB report
/// budget; `counts`, `totals` and `blocks_publish` cover every finding, listed or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    capture_digest: String,
    stage: Stage,
    findings: Vec<Finding>,
    counts: Counts,
    blocks_publish: bool,
    /// True when findings past the listed ones were counted but not listed.
    truncated: bool,
    /// Findings counted but not listed.
    omitted: usize,
    /// Every finding of each rule that ran, listed or not, in rule order.
    totals: BTreeMap<RuleId, usize>,
    /// Explicit assumptions used by default paste rules when they ran.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    assumptions: Vec<&'static str>,
    /// How exposed pads were identified (`"largest_pad_heuristic"` or `"explicit"`) when paste coverage ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    exposed_pad_basis: Option<&'static str>,
}

impl Report {
    /// SHA-256 of the canonical capture; a changed capture needs a new report.
    pub fn capture_digest(&self) -> &str {
        &self.capture_digest
    }
    /// Listed findings sorted by rule, subject and first occurrence.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }
    /// Clean only when no rule reports a finding, listed or not; errors never produce a report.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty() && self.omitted == 0
    }
    /// True when some findings were counted but not listed.
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    /// Findings counted but not listed, the ones after [`Report::findings`] in report order.
    pub fn omitted(&self) -> usize {
        self.omitted
    }
    /// Every finding per rule that ran, listed or not.
    pub fn totals(&self) -> &BTreeMap<RuleId, usize> {
        &self.totals
    }
    /// The stage whose rules ran.
    pub fn stage(&self) -> Stage {
        self.stage
    }
    /// Findings per severity.
    pub fn counts(&self) -> Counts {
        self.counts
    }
    /// True when a finding is an error from a rule that runs at publish. Informational only:
    /// publication validates on its own and never reads this report.
    pub fn blocks_publish(&self) -> bool {
        self.blocks_publish
    }
    /// Explicit assumptions active for the paste checks in this run.
    pub fn assumptions(&self) -> &[&'static str] {
        &self.assumptions
    }
    /// How exposed pads were identified when `paste.pad.coverage` ran (`"largest_pad_heuristic"` or `"explicit"`).
    pub fn exposed_pad_basis(&self) -> Option<&'static str> {
        self.exposed_pad_basis
    }
}

/// The only field read before the full structural decode, so a format is named before its fields.
#[derive(Deserialize)]
struct Header {
    format: String,
}

/// The transported documents, decoded structurally and bound to their manifest.
#[derive(Default)]
struct Transported {
    footprints: BTreeMap<Reference, FootprintCapture>,
    symbols: BTreeMap<Reference, Arc<[String]>>,
    contacts: Vec<ContactCapture>,
    parts: Vec<CapturedPart>,
}

impl Transported {
    /// Decode every footprint, symbol and part document. Category, manufacturer part, 3D model
    /// and lifecycle assertion records own no pads or package maps and are not decoded.
    fn read(documents: &Documents, work: &mut Budget) -> Result<Self, CheckError> {
        work.checkpoint()?;
        if documents.len() <= MAX_FILES {
            for (path, text) in documents {
                if text.len() > MAX_FILE_BYTES {
                    return Err(CheckError::TooLarge { what: path.clone(), limit: MAX_FILE_BYTES });
                }
            }
        }
        check_documents(documents).map_err(|reason| CheckError::Malformed { file: "documents".into(), reason })?;
        let library = documents
            .get("library.json")
            .map(|text| {
                reject_duplicate_json_keys(text)?;
                parse_manifest(text).map(|manifest| manifest.id)
            })
            .transpose()
            .map_err(|reason| CheckError::Malformed { file: "library.json".into(), reason })?;
        let mut transported = Self::default();
        let mut part_refs = BTreeSet::new();
        for (path, text) in documents.iter().filter(|(path, _)| path.as_str() != "library.json") {
            work.checkpoint()?;
            let malformed = |reason: &str| CheckError::Malformed { file: path.clone(), reason: reason.into() };
            let library = library.as_deref().ok_or_else(|| malformed("library.json is required to bind document identity"))?;
            if path.starts_with("footprints/") {
                let definition = decode_footprint(path, text)?;
                if definition.library != library {
                    return Err(malformed("Footprint library does not match library.json"));
                }
                let reference = Reference { library: definition.library.clone(), id: definition.id.clone(), revision: definition.revision };
                if transported.footprints.contains_key(&reference) {
                    return Err(malformed("Another document defines the same footprint revision"));
                }
                let source = CaptureSource::Document { path: path.clone() };
                let footprint = capture_definition(reference.clone(), source, &definition, work)?;
                transported.footprints.insert(reference, footprint);
            } else if path.starts_with("symbols/") {
                reject_duplicate_json_keys(text).map_err(|reason| malformed(&reason))?;
                let symbol = parse_symbol(text).map_err(|reason| malformed(&reason))?;
                let reference = Reference { library: library.into(), id: symbol.id.clone(), revision: symbol.revision() };
                work.reference(&reference)?;
                let terminals = copy_terminals(symbol.pins().iter().map(|pin| &pin.number), work)?;
                let source = CaptureSource::Document { path: path.clone() };
                transported.contacts.extend(mixed_contacts(&reference, &symbol, &source, work)?);
                if transported.symbols.insert(reference, terminals).is_some() {
                    return Err(malformed("Another document defines the same symbol revision"));
                }
            } else if path.starts_with("parts/") {
                let part = decode_part(path, text)?;
                if part.library != library {
                    return Err(malformed("Part library does not match library.json"));
                }
                let reference = part.reference();
                work.reference(&reference)?;
                if !part_refs.insert(reference) {
                    return Err(malformed("Another document defines the same part revision"));
                }
                transported.parts.push(CapturedPart::new(&part, CaptureSource::Document { path: path.clone() }, work)?);
            }
        }
        Ok(transported)
    }
}

/// Resolve an exact symbol once, from the transported documents first and then the catalog.
fn resolve_symbol<'a>(
    symbols: &'a mut BTreeMap<Reference, Arc<[String]>>,
    symbol: Option<&Reference>,
    catalog: &Catalog,
    work: &mut Budget,
) -> Result<&'a [String], CheckError> {
    let Some(reference) = symbol else {
        return Ok(&[]);
    };
    work.reference(reference)?;
    if !symbols.contains_key(reference) {
        let symbol = catalog.indexed_symbol(reference).ok_or_else(|| CheckError::Unresolved { kind: "symbol", reference: reference.clone() })?;
        let terminals = copy_terminals(symbol.pins().iter().map(|pin| &pin.number), work)?;
        symbols.insert(reference.clone(), terminals);
    }
    Ok(symbols.get(reference).map_or(&[], Arc::as_ref))
}

/// Copy terminal IDs only after charging their text and entry overhead.
fn copy_terminals<'a>(terminals: impl IntoIterator<Item = &'a String>, work: &mut Budget) -> Result<Arc<[String]>, CheckError> {
    let mut copy = Vec::new();
    for terminal in terminals {
        work.text(terminal)?;
        copy.push(terminal.clone());
    }
    Ok(copy.into())
}

/// The contacts of `symbol` that join more than one group of terminals, in unit order and then
/// by position. Charges every pin and keeps nothing for a contact with one group, such as
/// several GND `passive` terminals stacked on purpose.
fn mixed_contacts(
    reference: &Reference,
    symbol: &SymbolDefinition,
    source: &CaptureSource,
    work: &mut Budget,
) -> Result<Vec<ContactCapture>, CheckError> {
    let mut contacts = Vec::new();
    for unit in symbol.units() {
        work.text(unit.unit_id())?;
        let mut positions: BTreeMap<[i64; 2], Vec<&crate::schematic::PinDefinition>> = BTreeMap::new();
        for pin in unit.pins() {
            work.charge(64)?;
            work.text(&pin.number)?;
            work.text(pin.name.as_deref().unwrap_or_default())?;
            work.text(pin.electrical_type.as_str())?;
            positions.entry([pin.offset.x_nm, pin.offset.y_nm]).or_default().push(pin);
        }
        for (at_nm, pins) in positions {
            let groups = contact_groups(pins.iter().map(|pin| (pin.name.as_deref(), pin.electrical_type)));
            if groups > 1 {
                let terminals = pins
                    .iter()
                    .map(|pin| ContactTerminal { terminal: pin.number.clone(), name: pin.name.clone(), electrical_type: pin.electrical_type })
                    .collect();
                contacts.push(ContactCapture {
                    symbol: reference.clone(),
                    unit: unit.unit_id().into(),
                    at_nm,
                    terminals,
                    groups,
                    source: source.clone(),
                });
            }
        }
    }
    Ok(contacts)
}

/// How many groups of terminals one contact joins. Terminals with the same name and the same
/// electrical type form one group, so different pin numbers alone never make a contact mixed;
/// unnamed terminals of one type form one group of their own.
fn contact_groups<'a>(terminals: impl IntoIterator<Item = (Option<&'a str>, ElectricalType)>) -> usize {
    terminals.into_iter().map(|(name, electrical_type)| (name, electrical_type.as_str())).collect::<BTreeSet<_>>().len()
}

/// Read the format first, then check identity and pad-number spelling without requiring
/// unique pad numbers or publication readiness.
fn decode_footprint(path: &str, text: &str) -> Result<FootprintDefinition, CheckError> {
    let malformed = |error: serde_json::Error| CheckError::Malformed { file: path.into(), reason: error.to_string() };
    let header: Header = serde_json::from_str(text).map_err(malformed)?;
    if !crate::board::definition::FORMATS.contains(&header.format.as_str()) {
        return Err(CheckError::UnsupportedFormat { file: path.into(), format: header.format });
    }
    let scope = crate::board::definition::HeightKeyScope::enter();
    let definition: FootprintDefinition = serde_json::from_str(text).map_err(malformed)?;
    if definition.validate_format_with(scope.saw_null()).is_err() {
        return Err(CheckError::UnsupportedFormat { file: path.into(), format: definition.format });
    }
    if !definition.has_valid_identity() {
        return Err(CheckError::Malformed { file: path.into(), reason: "invalid footprint identity".into() });
    }
    // Leave oversized footprints to the existing capture limit instead of scanning their pads.
    if definition.pads.len() <= MAX_PADS
        && let Some(index) = definition.pads.iter().position(|pad| crate::schematic::PinNumber::new(&pad.number).is_none())
    {
        return Err(CheckError::Malformed { file: path.into(), reason: format!("invalid footprint pad number at pads[{index}].number") });
    }
    Ok(definition)
}

/// Decode a transported part with native format and header checks but without strict package-map validation.
fn decode_part(path: &str, text: &str) -> Result<PartDefinition, CheckError> {
    let malformed = |error: serde_json::Error| CheckError::Malformed { file: path.into(), reason: error.to_string() };
    let header: Header = serde_json::from_str(text).map_err(malformed)?;
    if PartDefinition::supported_format(&header.format).is_none() {
        return Err(CheckError::UnsupportedFormat { file: path.into(), format: header.format });
    }
    let part: PartDefinition = serde_json::from_str(text).map_err(malformed)?;
    validate_part_format(path, &part)?;
    part.validate_header().map_err(|reason| CheckError::Malformed { file: path.into(), reason })?;
    Ok(part)
}

/// Preserve native content errors for transported definitions and typed drafts, while keeping
/// the unsupported-format error for versions the native validator does not recognize.
/// Fixed parameter values are checked too, so a value the catalog loader would refuse (such
/// as a quantity written `"1.0"`) is reported as malformed with its parameter and rule.
fn validate_part_format(file: &str, part: &PartDefinition) -> Result<(), CheckError> {
    part.validate_format().map_err(|error| match error {
        PartFormatError::Incompatible(_) if PartDefinition::supported_format(&part.format).is_none() => {
            CheckError::UnsupportedFormat { file: file.into(), format: part.format.clone() }
        }
        PartFormatError::Incompatible(reason) | PartFormatError::InvalidContent(reason) => CheckError::Malformed { file: file.into(), reason },
    })?;
    part.validate_fixed_parameters().map_err(|reason| CheckError::Malformed { file: file.into(), reason })
}

/// Keep every pad and non-plated hole in authored order and number same-number pad occurrences.
fn capture_footprint<'a>(
    reference: Reference,
    source: CaptureSource,
    pads: impl Iterator<Item = (u64, &'a RectPad)>,
    holes: impl Iterator<Item = (u64, &'a CircularNpth)>,
    process: Option<Process>,
    courtyard: (bool, bool),
    work: &mut Budget,
) -> Result<FootprintCapture, CheckError> {
    work.charge(128)?;
    work.reference(&reference)?;
    work.source(&source)?;
    let what = |items: &str| format!("{items} of footprint {}/{} revision {}", reference.library, reference.id, reference.revision);
    let mut ordinals: BTreeMap<&str, u16> = BTreeMap::new();
    let mut occurrences = Vec::new();
    for (index, pad) in pads {
        if occurrences.len() == MAX_PADS {
            return Err(CheckError::TooLarge { what: what("Pads"), limit: MAX_PADS });
        }
        work.charge(256)?;
        work.text(&pad.number)?;
        let ordinal = ordinals.entry(pad.number.as_str()).or_insert(0);
        *ordinal = ordinal.saturating_add(1);
        occurrences.push(PadOccurrence { index, ordinal: *ordinal, number: pad.number.clone(), pad: pad.clone() });
    }
    let mut captured = Vec::new();
    for (index, hole) in holes {
        if captured.len() == MAX_HOLES {
            return Err(CheckError::TooLarge { what: what("Non-plated holes"), limit: MAX_HOLES });
        }
        work.charge(64)?;
        captured.push(HoleOccurrence { index, hole: hole.clone() });
    }
    let (courtyard_required, has_courtyard) = courtyard;
    Ok(FootprintCapture { reference, source, pads: occurrences, holes: captured, process, courtyard_required, has_courtyard })
}

/// Capture a decoded native definition, indexing pads and non-plated holes by array position.
fn capture_definition(
    reference: Reference,
    source: CaptureSource,
    definition: &FootprintDefinition,
    work: &mut Budget,
) -> Result<FootprintCapture, CheckError> {
    let index = |position: usize| u64::try_from(position).unwrap_or(u64::MAX);
    let pads = definition.pads.iter().enumerate().map(|(position, pad)| (index(position), pad));
    let holes = definition.non_plated_holes.iter().enumerate().map(|(position, hole)| (index(position), hole));
    capture_footprint(reference, source, pads, holes, definition.process, (definition.courtyard_required, definition.has_courtyard()), work)
}

/// Capture the pads and non-plated holes of a footprint authoring draft. Holes are not pads.
fn draft_footprint(item: &Item, work: &mut Budget) -> Result<FootprintCapture, CheckError> {
    if item.kind != Kind::Footprint {
        return Err(CheckError::Malformed { file: "item".into(), reason: "Only footprint drafts carry pad occurrences".into() });
    }
    work.charge(item.objects.len())?;
    work.text(&item.library)?;
    work.text(&item.id)?;
    let pads = item.objects.iter().filter_map(|(id, primitive)| match primitive {
        Primitive::Pad { pad } => Some((*id, pad)),
        _ => None,
    });
    let holes = item.objects.iter().filter_map(|(id, primitive)| match primitive {
        Primitive::NonPlatedHole { hole } => Some((*id, hole)),
        _ => None,
    });
    let reference = Reference { library: item.library.clone(), id: item.id.clone(), revision: item.revision };
    capture_footprint(reference, CaptureSource::Draft, pads, holes, item.process, (item.courtyard_required, item.has_courtyard()), work)
}

/// Refuse an oversized package, and charge all map entries before copying the map. Repeated
/// assignments count toward aggregate work even if they add no distinct pad to the set.
fn bounded_package(part: &Reference, name: &str, package: &Package, work: &mut Budget) -> Result<(), CheckError> {
    let what = || format!("Package {name} of part {}/{} revision {}", part.library, part.id, part.revision);
    if package.mapping.len() > MAX_PACKAGE_TERMINALS {
        return Err(CheckError::TooLarge { what: what(), limit: MAX_PACKAGE_TERMINALS });
    }
    if package.unconnected_pads.len() > MAX_PADS || package.mapping.values().any(|pads| pads.len() > MAX_PADS) {
        return Err(CheckError::TooLarge { what: what(), limit: MAX_PADS });
    }
    for terminal in package.mapping.keys() {
        work.charge(64)?;
        work.text(terminal)?;
    }
    let mut distinct_pads = BTreeSet::new();
    for pad in package.mapping.values().flatten().chain(&package.unconnected_pads) {
        work.text(pad)?;
        if distinct_pads.insert(pad.as_str()) && distinct_pads.len() > MAX_PADS {
            return Err(CheckError::TooLarge { what: what(), limit: MAX_PADS });
        }
    }
    Ok(())
}

/// Refuse assignments that cannot belong to this package. Missing real terminals and
/// missing or repeated pads still reach the checker as findings.
fn validate_package_assignments(package: &PackageCapture, has_symbol: bool, terminals: &BTreeSet<&str>, file: &str) -> Result<(), CheckError> {
    let name = &package.package;
    let malformed = |reason| CheckError::Malformed { file: file.into(), reason };
    if !has_symbol && (!package.mapping.is_empty() || !package.unconnected_pads.is_empty()) {
        return Err(malformed(format!("Package {name:?} has a mapping or unconnected pads but the part has no symbol.")));
    }
    if let Some(terminal) = package.mapping.keys().find(|terminal| !terminals.contains(terminal)) {
        return Err(malformed(format!("Package {name:?} maps unknown symbol terminal {terminal:?}.")));
    }
    Ok(())
}

/// Only data needed by the checker survives the decode of each native part document.
struct CapturedPart {
    source: Arc<CaptureSource>,
    symbol: Option<Arc<Reference>>,
    packages: Vec<PackageCapture>,
}

impl CapturedPart {
    /// Charge package limits and pack assignments before dropping the native part map.
    fn new(part: &PartDefinition, source: CaptureSource, work: &mut Budget) -> Result<Self, CheckError> {
        let reference = Arc::new(part.reference());
        let source = Arc::new(source);
        work.reference(&reference)?;
        work.source(&source)?;
        if part.packages.len() > MAX_PACKAGES {
            let what = format!("Packages of part {}/{} revision {}", reference.library, reference.id, reference.revision);
            return Err(CheckError::TooLarge { what, limit: MAX_PACKAGES });
        }
        let symbol = part.symbol.clone().map(Arc::new);
        let empty_terminals = Arc::default();
        let mut packages = Vec::with_capacity(part.packages.len());
        for (name, package) in &part.packages {
            work.charge(256)?;
            work.text(name)?;
            work.reference(&package.footprint)?;
            bounded_package(&reference, name, package, work)?;
            packages.push(PackageCapture {
                part: Arc::clone(&reference),
                package: name.clone(),
                source: Arc::clone(&source),
                symbol: symbol.clone(),
                footprint: package.footprint.clone(),
                mapping: TerminalMapping::from_map(&package.mapping),
                unconnected_pads: PadLabels::from_labels(&package.unconnected_pads),
                terminals: Arc::clone(&empty_terminals),
            });
        }
        Ok(Self { source, symbol, packages })
    }
}

impl Capture {
    /// Capture a whole transported library: its footprints and the packages of its parts.
    pub fn from_documents(documents: &Documents, catalog: &Catalog) -> Result<Self, CheckError> {
        Self::new(documents, None, None, catalog)
    }

    /// Capture the pads of one footprint authoring draft.
    pub fn from_item(item: &Item) -> Result<Self, CheckError> {
        Self::new(&Documents::new(), Some(item), None, &Catalog::default())
    }

    /// Capture a generic part draft, resolving its references in the documents and then the catalog.
    pub fn from_part_record(record: &Record, documents: &Documents, catalog: &Catalog) -> Result<Self, CheckError> {
        Self::new(documents, None, Some(record), catalog)
    }

    /// Capture documents and optional drafts once. Exact references resolve in the transported
    /// documents first and then in the catalog; an unresolved reference is an error.
    /// Refuses the whole capture if its work exceeds the aggregate budget. Findings past the
    /// report budget are counted, not refused.
    pub fn new(documents: &Documents, item: Option<&Item>, record: Option<&Record>, catalog: &Catalog) -> Result<Self, CheckError> {
        Self::new_bounded(documents, item, record, catalog, &mut Budget::work(MAX_WORK), &mut Budget::report(MAX_REPORT_BYTES))
    }

    /// Capture the requested documents and drafts within both work and report budgets using default paste options.
    fn new_bounded(
        documents: &Documents,
        item: Option<&Item>,
        record: Option<&Record>,
        catalog: &Catalog,
        work: &mut Budget,
        output: &mut Budget,
    ) -> Result<Self, CheckError> {
        Self::with_paste(documents, item, record, catalog, work, output, PasteOptions::default())
    }

    /// Capture the requested documents and drafts within both work and report budgets with explicit paste options.
    fn with_paste(
        documents: &Documents,
        item: Option<&Item>,
        record: Option<&Record>,
        catalog: &Catalog,
        work: &mut Budget,
        output: &mut Budget,
        paste: PasteOptions,
    ) -> Result<Self, CheckError> {
        paste.validate()?;
        let Transported { mut footprints, mut symbols, mut contacts, mut parts } = Transported::read(documents, work)?;
        let draft = item.map(|item| draft_footprint(item, work)).transpose()?;
        match record {
            Some(Record::Part(part)) => {
                validate_part_format("record", part)?;
                parts.push(CapturedPart::new(part, CaptureSource::Draft, work)?);
            }
            Some(Record::Orderable(_)) => {
                return Err(CheckError::Malformed { file: "record".into(), reason: "Only generic part drafts own package maps".into() });
            }
            None => {}
        }
        let mut packages = Vec::with_capacity(parts.iter().map(|part| part.packages.len()).sum());
        for part in parts {
            let terminals = resolve_symbol(&mut symbols, part.symbol.as_deref(), catalog, work)?;
            let terminal_ids = if part.packages.iter().any(|package| !package.mapping.is_empty()) {
                terminals.iter().map(String::as_str).collect()
            } else {
                BTreeSet::new()
            };
            let file = match part.source.as_ref() {
                CaptureSource::Document { path } => path.as_str(),
                _ => "record",
            };
            for package in part.packages {
                validate_package_assignments(&package, part.symbol.is_some(), &terminal_ids, file)?;
                let target = &package.footprint;
                if let std::collections::btree_map::Entry::Vacant(entry) = footprints.entry(target.clone()) {
                    let definition = catalog
                        .footprint(&target.library, &target.id, target.revision)
                        .ok_or_else(|| CheckError::Unresolved { kind: "footprint", reference: target.clone() })?;
                    let footprint = capture_definition(target.clone(), CaptureSource::Catalog, &definition, work)?;
                    entry.insert(footprint);
                }
                packages.push(package);
            }
        }
        let mut footprints: Vec<_> = footprints.into_values().chain(draft).collect();
        footprints.sort_by(|a, b| (&a.reference, &a.source).cmp(&(&b.reference, &b.source)));
        packages.sort_unstable_by(|a, b| (&a.part, &a.package, &a.source).cmp(&(&b.part, &b.package, &b.source)));
        // Evaluation charges each package's traversal of its symbol terminals. Share the
        // terminal list itself, including when it is serialized into the capture digest.
        contacts.sort_by(|a, b| (&a.symbol, &a.unit, a.at_nm, &a.source).cmp(&(&b.symbol, &b.unit, b.at_nm, &b.source)));
        let (findings, omitted) = evaluate_with_symbols(&footprints, &packages, &contacts, Some(&symbols), work, output, &paste)?;
        for package in &mut packages {
            if let Some(symbol) = &package.symbol {
                work.checkpoint()?;
                package.terminals = symbols.get(symbol.as_ref()).cloned().unwrap_or_default();
            }
        }
        let mut hash = CaptureHash { sha: Sha256::new(), work: &*work, until_checkpoint: 0 };
        let encoded = serde_json::to_writer(&mut hash, &(&footprints, &packages, &contacts));
        work.checkpoint()?;
        encoded.map_err(|error| CheckError::Malformed { file: "capture".into(), reason: error.to_string() })?;
        let digest = format!("{:x}", hash.sha.finalize());
        Ok(Self { footprints, packages, contacts, digest, findings, omitted, paste_options: paste })
    }

    /// Captured footprints sorted by exact reference and source.
    pub fn footprints(&self) -> &[FootprintCapture] {
        &self.footprints
    }
    /// Captured packages sorted by part, package and source.
    pub fn packages(&self) -> &[PackageCapture] {
        &self.packages
    }
    /// Mixed contacts of transported symbols, sorted by symbol, unit, position and source.
    pub fn contacts(&self) -> &[ContactCapture] {
        &self.contacts
    }
    /// SHA-256 of the canonical capture.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

/// Stream the original compact canonical JSON into SHA-256, without a second capture-sized buffer.
struct CaptureHash<'a> {
    sha: Sha256,
    work: &'a Budget,
    until_checkpoint: usize,
}

impl std::io::Write for CaptureHash<'_> {
    /// Check cancellation between chunks of the canonical capture, not for each JSON token.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() >= self.until_checkpoint {
            self.work.checkpoint().map_err(|error| std::io::Error::other(error.to_string()))?;
            self.until_checkpoint = 4096;
        }
        self.until_checkpoint = self.until_checkpoint.saturating_sub(bytes.len());
        self.sha.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Index a footprint once, retaining authored order within each pad number.
fn by_number<'a>(pads: &'a [PadOccurrence], work: &mut Budget) -> Result<BTreeMap<&'a str, Vec<PadOccurrenceRef>>, CheckError> {
    let mut groups: BTreeMap<&str, Vec<PadOccurrenceRef>> = BTreeMap::new();
    for pad in pads {
        work.text(&pad.number)?;
        groups.entry(pad.number.as_str()).or_default().push(PadOccurrenceRef { index: pad.index, ordinal: pad.ordinal });
    }
    Ok(groups)
}

/// Exact perimeter of one closed planar boundary loop (line and arc segments) in nanometres.
fn loop_perimeter_nm(edges: &[pcbcraft_geometry::planar::Edge]) -> f64 {
    use pcbcraft_geometry::planar::Edge;
    edges
        .iter()
        .enumerate()
        .map(|(index, edge)| match *edge {
            Edge::Line { start_nm } => {
                let next = match edges[(index + 1) % edges.len()] {
                    Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
                };
                (next[0] - start_nm[0]).hypot(next[1] - start_nm[1])
            }
            Edge::Arc { radius_nm, sweep_rad, .. } => radius_nm * sweep_rad.abs(),
        })
        .sum()
}

/// Floored stencil area ratio of one paste aperture in thousandths when it fails the strict
/// `> min_per_mille / 1000` check on `stencil_thickness_nm` foil. Basic shapes compare exact
/// fixed-point `i128` area and perimeter before flooring; analytic openings split into islands
/// and return the smallest failing island's ratio.
fn undersized_land_area_ratio_per_mille(geometry: &LandGeometry, stencil_thickness_nm: u32, min_per_mille: u32) -> Option<i64> {
    if !(1..=MAX_OFFSET_NM).contains(&geometry.width_nm) || !(1..=MAX_OFFSET_NM).contains(&geometry.height_nm) {
        return None;
    }
    match &geometry.shape {
        PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Oval | PadShape::Circle => {
            opening_area::undersized_basic_area_ratio_per_mille(geometry, stencil_thickness_nm, min_per_mille)
        }
        PadShape::Polygon { points, stroke_nm } => {
            if !PadShape::valid_polygon(points, *stroke_nm) {
                return None;
            }
            let foil = f64::from(stencil_thickness_nm);
            let (mut twice_area, mut perimeter) = (0.0_f64, 0.0_f64);
            for (index, &a) in points.iter().enumerate() {
                let b = points[(index + 1) % points.len()];
                twice_area += a.x_nm as f64 * b.y_nm as f64 - b.x_nm as f64 * a.y_nm as f64;
                perimeter += ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64);
            }
            let mut area = twice_area.abs() / 2.;
            if *stroke_nm > 0 {
                // Native validation permits positive stroke only on strictly convex polygons.
                // Steiner's formula gives exact area and perimeter of the rounded offset.
                let r = *stroke_nm as f64 / 2.;
                area += perimeter * r + std::f64::consts::PI * r * r;
                perimeter += 2. * std::f64::consts::PI * r;
            }
            if !(area > 0. && perimeter > 0.) {
                return None;
            }
            let ratio = 1000. * area / (perimeter * foil);
            (ratio <= f64::from(min_per_mille)).then(|| ratio.floor() as i64)
        }
        PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
            let foil = f64::from(stencil_thickness_nm);
            let material = geometry.shape.analytic_material([geometry.width_nm, geometry.height_nm]).ok()?;
            let ratio = material
                .islands()
                .filter_map(|island| {
                    let area = island.area().ok()?.value_nm2;
                    let boundaries = island.boundaries().ok()?;
                    let perimeter: f64 = boundaries
                        .iter()
                        .flat_map(|boundary| std::iter::once(&boundary.outer).chain(boundary.holes.iter()))
                        .map(|edges| loop_perimeter_nm(edges))
                        .sum();
                    (area > 0. && perimeter > 0.).then(|| 1000. * area / (perimeter * foil))
                })
                .reduce(f64::min)?;
            (ratio <= f64::from(min_per_mille)).then(|| ratio.floor() as i64)
        }
    }
}

/// Resolved paste apertures of one captured pad: explicit windowed paste openings (formats 15/21),
/// per-side paste overrides (format 9+), process-derived paste offsets (format 14+), or the
/// default mounting copper land on a surface pad.
fn paste_apertures(pad: &RectPad, footprint_process: Option<Process>) -> Vec<LandGeometry> {
    let mut apertures = Vec::new();
    let valid_process = pad.process.is_none_or(Process::valid) && footprint_process.is_none_or(Process::valid);
    let process = pad.process.unwrap_or_default().inherit(footprint_process.unwrap_or_default());
    for mounting in [true, false] {
        if let Some(stack) = &pad.pad_stack {
            let openings = stack.paste_openings(mounting);
            if !openings.is_empty() {
                apertures.extend(openings.iter().map(|land| land.geometry.clone()));
                continue;
            }
            let explicit = if mounting { &stack.mounting_paste } else { &stack.opposite_paste };
            if let Some(feature) = explicit {
                if let LayerFeature::Shape { land } = feature {
                    apertures.push(land.geometry.clone());
                }
                continue;
            }
        }
        if mounting && pad.copper == CopperBinding::ComponentSide && pad.drill_nm.is_none() && pad.plated_slot.is_none() {
            let Some(land) = pad.mounting_land() else {
                continue;
            };
            // Transported drafts can contain invalid radii or strokes. Process offsets assume a valid source land.
            if !land.valid(pad.center, None) {
                continue;
            }
            if valid_process && (process.paste_margin_nm.unwrap_or(0) != 0 || process.paste_ratio_ppm.unwrap_or(0) != 0) {
                if let Ok(Some(Some(derived))) = process.derived_aperture(pad, true, true) {
                    apertures.push(derived.geometry);
                }
            } else {
                apertures.push(land.geometry);
            }
        }
    }
    apertures
}

/// Smallest failing stencil area ratio across the resolved paste apertures of one pad.
fn undersized_pad_area_ratio_per_mille(pad: &RectPad, footprint_process: Option<Process>, options: &PasteOptions) -> Option<i64> {
    paste_apertures(pad, footprint_process)
        .iter()
        .filter_map(|geometry| undersized_land_area_ratio_per_mille(geometry, options.stencil_thickness_nm, options.area_ratio_min_per_mille))
        .min()
}

/// Return the measured ring only when it is below the inclusive minimum. The contour compares
/// the margin to the opening radius plus the minimum before producing the rounded report value.
fn undersized_ring_nm(land: &Contour, center: Point, diameter: i64, minimum: i64) -> Option<i64> {
    let margin = land.boundary_margin_nm(center);
    if !margin.is_finite() {
        return None;
    }
    let compare = |ring| land.cmp_local_boundary_margin(center, diameter + 2 * ring);
    if compare(minimum) != Ordering::Less {
        return None;
    }
    let estimate = (margin - diameter as f64 / 2.).floor() as i64;
    // At bounded footprint scales the estimate can only mis-floor next to an integer.
    // Check both adjacent boundaries with the same predicate used for acceptance.
    Some(if compare(estimate) == Ordering::Less {
        estimate - 1
    } else if compare(estimate + 1) != Ordering::Less {
        estimate + 1
    } else {
        estimate
    })
}

fn relative_to_land(point: Point, origin: Point) -> Point {
    Point { x_nm: point.x_nm - origin.x_nm, y_nm: point.y_nm - origin.y_nm }
}

/// Minimum margin around the whole plated opening on one external copper contour. A slot's cap
/// discs bound the ring of its connecting strip too, because a supported slotted land is convex.
fn undersized_plated_ring_nm(pad: &RectPad, (origin, land): &(Point, Contour)) -> Option<i64> {
    let ring = |center, diameter| undersized_ring_nm(land, relative_to_land(center, *origin), diameter, MIN_PLATED_RING_NM);
    if let Some(slot) = pad.plated_slot {
        let slot = slot.resolve(pad.center, 0, false)?;
        return slot.cap_centres().into_iter().filter_map(|center| ring(center, slot.width_nm())).min();
    }
    let drill = pad.drill_nm.filter(|drill| (1..=MAX_OFFSET_NM).contains(drill))?;
    ring(pad.center, drill)
}

/// Annular-ring and paste area-ratio findings for one footprint, offered directly into `listing`
/// under the work cancellation checkpoints and report byte budget.
fn geometry_findings(footprint: &FootprintCapture, paste_options: &PasteOptions, work: &Budget, listing: &mut Listing<'_>) -> Result<(), CheckError> {
    let valid_holes: Vec<_> = footprint.holes.iter().filter(|hole| hole.hole.valid()).collect();
    let holes_envelope = (!valid_holes.is_empty()).then(|| {
        valid_holes.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |[min_x, min_y, max_x, max_y], hole| {
            let (x, y) = (hole.hole.center.x_nm as f64, hole.hole.center.y_nm as f64);
            [min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y)]
        })
    });
    for occurrence in &footprint.pads {
        work.checkpoint()?;
        let occ_ref = PadOccurrenceRef { index: occurrence.index, ordinal: occurrence.ordinal };
        let pad_key = SubjectKey::Pad { footprint: &footprint.reference, number: &occurrence.number, source: &footprint.source };
        let pad_bytes = Budget::finding_bytes(&footprint.reference, &footprint.source, None, &occurrence.number, 1);

        let paste = RuleId::PadPasteAreaRatio;
        if let Some(value) = undersized_pad_area_ratio_per_mille(&occurrence.pad, footprint.process, paste_options) {
            let limit =
                Limit { value: i64::from(paste_options.area_ratio_min_per_mille), unit: Unit::PerMille, comparator: Comparator::ExclusiveMin };
            let basis = if paste_options.area_ratio_min_per_mille != DEFAULT_AREA_RATIO_MIN_PER_MILLE {
                Basis::ProjectRule { doc: "docs/libraries/footprint-schema.md", section: "Paste coverage" }
            } else if paste_options.stencil_thickness_nm == DEFAULT_STENCIL_THICKNESS_NM {
                paste.basis()
            } else {
                Basis::Standard {
                    doc: "IPC-7525",
                    edition: "May 2000",
                    clause: "3.2.1.1",
                    table: None,
                    condition: "resolved paste aperture on the configured stencil foil",
                }
            };
            listing.offer(paste, pad_key, Some(&occ_ref), pad_bytes, || {
                let subject =
                    Subject::Pad { footprint: footprint.reference.clone(), number: occurrence.number.clone(), source: footprint.source.clone() };
                Finding::with_limit_and_basis(paste, subject, Quantity { value, unit: Unit::PerMille }, limit, basis, vec![occ_ref])
            })?;
        }

        let has_plated = occurrence.pad.drill_nm.is_some() || occurrence.pad.plated_slot.is_some();
        if !has_plated && holes_envelope.is_none() {
            continue;
        }
        let lands = occurrence.pad.external_copper_contours();
        if has_plated && let Some(ring) = lands.iter().flatten().filter_map(|land| undersized_plated_ring_nm(&occurrence.pad, land)).min() {
            listing.offer(RuleId::PadAnnularRingPlated, pad_key, Some(&occ_ref), pad_bytes, || {
                let subject =
                    Subject::Pad { footprint: footprint.reference.clone(), number: occurrence.number.clone(), source: footprint.source.clone() };
                Finding::measured(RuleId::PadAnnularRingPlated, subject, ring, vec![occ_ref])
            })?;
        }

        let Some([h_min_x, h_min_y, h_max_x, h_max_y]) = holes_envelope else {
            continue;
        };
        let bounded_lands: Vec<_> = lands
            .iter()
            .flatten()
            .map(|(origin, land)| {
                // Only the broad-phase envelope is in footprint coordinates.
                let [left, top, right, bottom] = land.bounds();
                let (x, y) = (origin.x_nm as f64, origin.y_nm as f64);
                (land, *origin, [left + x, top + y, right + x, bottom + y])
            })
            .filter(|(_, _, [min_x, min_y, max_x, max_y])| *max_x > h_min_x && *min_x < h_max_x && *max_y > h_min_y && *min_y < h_max_y)
            .collect();
        if bounded_lands.is_empty() {
            continue;
        }
        // Include the hole index in addition to the surrounding pad number.
        let hole_bytes = pad_bytes.saturating_add(32);
        for hole in &valid_holes {
            work.checkpoint()?;
            let (hx, hy) = (hole.hole.center.x_nm as f64, hole.hole.center.y_nm as f64);
            let ring = bounded_lands
                .iter()
                .filter(|(_, _, [min_x, min_y, max_x, max_y])| hx > *min_x && hx < *max_x && hy > *min_y && hy < *max_y)
                .map(|(land, origin, _)| (*land, relative_to_land(hole.hole.center, *origin)))
                .filter(|(land, center)| land.cmp_local_boundary_margin(*center, 0) == Ordering::Greater)
                .filter_map(|(land, center)| undersized_ring_nm(land, center, hole.hole.diameter_nm, MIN_NON_PLATED_RING_NM))
                .min();
            if let Some(ring) = ring {
                let key =
                    SubjectKey::Hole { footprint: &footprint.reference, hole: hole.index, number: &occurrence.number, source: &footprint.source };
                listing.offer(RuleId::HoleAnnularRingNonPlated, key, Some(&occ_ref), hole_bytes, || {
                    let subject = Subject::Hole {
                        footprint: footprint.reference.clone(),
                        hole: hole.index,
                        number: occurrence.number.clone(),
                        source: footprint.source.clone(),
                    };
                    Finding::measured(RuleId::HoleAnnularRingNonPlated, subject, ring, vec![occ_ref])
                })?;
            }
        }
    }
    Ok(())
}

/// The one checker with the built-in rules at the edit stage and their default severities.
pub fn check(capture: &Capture) -> Report {
    report(capture, RULES, Stage::Edit)
}

/// The one checker, run by the `library.check` command with its stage and severity overrides;
/// `rules` is the registered rule set, normally [`RULES`]. Publication does not consult the
/// report, so an override changes only this report, never what publication validates.
///
/// # Errors
/// Refuses a rule set with a repeated identity, an override of an unknown rule, or one below a
/// required rule's floor.
pub fn check_with(capture: &Capture, options: &Options, rules: &[Rule]) -> Result<Report, CheckError> {
    let rules = options.resolve(rules)?;
    Ok(report(capture, &rules, options.stage))
}

/// Keep the findings of rules that run at `stage`, give each its rule's severity and count them,
/// together with the findings counted but not listed. A rule missing from `rules` reports nothing.
fn report(capture: &Capture, rules: &[Rule], stage: Stage) -> Report {
    let ran = |id: RuleId| rules.iter().find(|rule| rule.id == id && rule.stages.contains(&stage));
    let mut tally = Tally::default();
    for rule in rules.iter().filter(|rule| rule.stages.contains(&stage)) {
        tally.totals.entry(rule.id).or_insert(0);
    }
    let findings = capture
        .findings
        .iter()
        .filter_map(|finding| {
            let rule = ran(finding.rule)?;
            tally.add(rule, 1);
            Some(Finding { severity: rule.severity, ..finding.clone() })
        })
        .collect();
    let mut omitted = 0usize;
    for (&id, &count) in &capture.omitted {
        if let Some(rule) = ran(id) {
            tally.add(rule, count);
            omitted = omitted.saturating_add(count);
        }
    }
    let Tally { counts, blocks_publish, totals } = tally;
    let mut assumptions = Vec::new();
    if ran(RuleId::PadPasteAreaRatio).is_some() && capture.paste_options.stencil_thickness_nm == DEFAULT_STENCIL_THICKNESS_NM {
        assumptions.push("Stencil foil thickness 0.125 mm is an assumed typical value from the IPC-7525 Table 1 range.");
    }
    let exposed_pad_basis = ran(RuleId::PastePadCoverage).map(|_| capture.paste_options.exposed_pad_basis());
    Report {
        capture_digest: capture.digest.clone(),
        stage,
        findings,
        counts,
        blocks_publish,
        truncated: omitted > 0,
        omitted,
        totals,
        assumptions,
        exposed_pad_basis,
    }
}

/// Findings per severity and per rule, listed or not.
#[derive(Default)]
struct Tally {
    counts: Counts,
    blocks_publish: bool,
    totals: BTreeMap<RuleId, usize>,
}

impl Tally {
    fn add(&mut self, rule: &Rule, count: usize) {
        let severity = match rule.severity {
            Severity::Error => &mut self.counts.error,
            Severity::Warning => &mut self.counts.warning,
            Severity::Info => &mut self.counts.info,
        };
        *severity = severity.saturating_add(count);
        let total = self.totals.entry(rule.id).or_insert(0);
        *total = total.saturating_add(count);
        self.blocks_publish |= count > 0 && rule.severity == Severity::Error && rule.stages.contains(&Stage::Publish);
    }
}

/// Every built-in rule's listed findings, sorted by rule, subject and first occurrence.
#[cfg(test)]
fn evaluate(
    footprints: &[FootprintCapture],
    packages: &[PackageCapture],
    work: &mut Budget,
    output: &mut Budget,
) -> Result<Vec<Finding>, CheckError> {
    evaluate_with_symbols(footprints, packages, &[], None, work, output, &PasteOptions::default()).map(|(findings, _)| findings)
}

/// Evaluate every built-in rule. With `symbols`, read resolved symbol terminals from it and
/// charge each package's traversal before checking those terminals. Each captured contact is one
/// mixed-contact finding. Return the findings that fit the report budget, in report order, and a
/// count per rule of the rest.
fn evaluate_with_symbols(
    footprints: &[FootprintCapture],
    packages: &[PackageCapture],
    contacts: &[ContactCapture],
    symbols: Option<&BTreeMap<Reference, Arc<[String]>>>,
    work: &mut Budget,
    output: &mut Budget,
    paste: &PasteOptions,
) -> Result<(Vec<Finding>, BTreeMap<RuleId, usize>), CheckError> {
    let mut listing = Listing::new(output)?;
    paste::evaluate(footprints, paste, work, &mut listing)?;
    let mut published = BTreeMap::new();
    for footprint in footprints {
        work.checkpoint()?;
        let groups = by_number(&footprint.pads, work)?;
        for (&number, occurrences) in groups.iter().filter(|(_, occurrences)| occurrences.len() > 1) {
            let bytes = Budget::finding_bytes(&footprint.reference, &footprint.source, None, number, occurrences.len());
            let key = SubjectKey::Pad { footprint: &footprint.reference, number, source: &footprint.source };
            listing.offer(RuleId::PadNumberRepeated, key, occurrences.first(), bytes, || {
                let subject = Subject::Pad { footprint: footprint.reference.clone(), number: number.into(), source: footprint.source.clone() };
                Finding::new(RuleId::PadNumberRepeated, subject, occurrences.len(), occurrences.clone())
            })?;
        }
        geometry_findings(footprint, paste, work, &mut listing)?;
        if footprint.courtyard_required && !footprint.pads.is_empty() && !footprint.has_courtyard {
            let bytes = Budget::finding_bytes(&footprint.reference, &footprint.source, None, "", 0);
            let key = SubjectKey::Footprint { footprint: &footprint.reference, source: &footprint.source };
            listing.offer(RuleId::FootprintCourtyardMissing, key, None, bytes, || {
                let subject = Subject::Footprint { footprint: footprint.reference.clone(), source: footprint.source.clone() };
                Finding::new(RuleId::FootprintCourtyardMissing, subject, 0, Vec::new())
            })?;
        }
        // Package maps name published footprints, so a draft never stands in for one.
        if footprint.source != CaptureSource::Draft {
            published.insert(&footprint.reference, groups);
        }
    }
    let symbol_terminals: BTreeMap<&Reference, BTreeSet<&str>> = symbols
        .map(|map| map.iter().map(|(reference, terminals)| (reference, terminals.iter().map(String::as_str).collect())).collect())
        .unwrap_or_default();
    // Charge each package for traversing the shared list, including hashing its canonical form.
    let terminal_work: BTreeMap<&Reference, usize> = symbols
        .map(|map| {
            map.iter()
                .map(|(reference, terminals)| (reference, terminals.iter().map(String::as_str).map(budget::text_cost).fold(0, usize::saturating_add)))
                .collect()
        })
        .unwrap_or_default();
    let empty_terminals = BTreeSet::new();
    for package in packages {
        work.checkpoint()?;
        let footprint =
            published.get(&package.footprint).ok_or_else(|| CheckError::Unresolved { kind: "footprint", reference: package.footprint.clone() })?;
        // Capture already charged this package's map entries and each resolved symbol; the
        // package's traversal of its symbol terminals is charged here, before they are checked.
        if let (Some(_), Some(symbol)) = (symbols, &package.symbol) {
            work.charge(terminal_work.get(symbol.as_ref()).copied().unwrap_or(0))?;
        }
        let pad = |number: &str| Subject::PackagePad {
            part: Reference::clone(&package.part),
            package: package.package.clone(),
            number: number.into(),
            source: CaptureSource::clone(&package.source),
        };
        let owned_terminals: BTreeSet<&str>;
        let terminals: &BTreeSet<&str> = match (symbols, &package.symbol) {
            (Some(_), Some(reference)) => symbol_terminals.get(reference.as_ref()).unwrap_or(&empty_terminals),
            (Some(_), None) => &empty_terminals,
            (None, _) => {
                owned_terminals = package.terminals.iter().map(String::as_str).collect();
                &owned_terminals
            }
        };
        for &terminal in terminals {
            work.checkpoint()?;
            let mapped = package.mapping.count(terminal);
            if mapped == 0 {
                let bytes = Budget::finding_bytes(&package.part, &package.source, Some(&package.package), terminal, 0);
                let key = SubjectKey::Terminal { part: &package.part, package: &package.package, terminal, source: &package.source };
                listing.offer(RuleId::PackageTerminalUnmapped, key, None, bytes, || {
                    let subject = Subject::Terminal {
                        part: Reference::clone(&package.part),
                        package: package.package.clone(),
                        terminal: terminal.into(),
                        source: CaptureSource::clone(&package.source),
                    };
                    Finding::new(RuleId::PackageTerminalUnmapped, subject, mapped, Vec::new())
                })?;
            }
        }
        let mut assigned: BTreeMap<&str, usize> = BTreeMap::new();
        for number in package.mapping.pads().chain(package.unconnected_pads.iter()) {
            work.checkpoint()?;
            *assigned.entry(number).or_default() += 1;
        }
        if package.symbol.is_some() {
            for (number, occurrences) in footprint {
                // Symbol-backed packages still evaluate each distinct pad's coverage.
                work.text(number)?;
                if !assigned.contains_key(number) {
                    let bytes = Budget::finding_bytes(&package.part, &package.source, Some(&package.package), number, occurrences.len());
                    listing.offer(RuleId::PackagePadUnaccounted, package_pad(package, number), occurrences.first(), bytes, || {
                        Finding::new(RuleId::PackagePadUnaccounted, pad(number), 0, occurrences.clone())
                    })?;
                }
            }
        }
        for (number, count) in &assigned {
            work.checkpoint()?;
            let occurrences = footprint.get(number).map_or(&[][..], Vec::as_slice);
            if occurrences.is_empty() {
                let bytes = Budget::finding_bytes(&package.part, &package.source, Some(&package.package), number, 0);
                listing.offer(RuleId::PackagePadNotInFootprint, package_pad(package, number), None, bytes, || {
                    Finding::new(RuleId::PackagePadNotInFootprint, pad(number), 0, Vec::new())
                })?;
            }
            if *count > 1 {
                let bytes = Budget::finding_bytes(&package.part, &package.source, Some(&package.package), number, occurrences.len());
                listing.offer(RuleId::PackagePadRepeated, package_pad(package, number), occurrences.first(), bytes, || {
                    Finding::new(RuleId::PackagePadRepeated, pad(number), *count, occurrences.to_vec())
                })?;
            }
        }
    }
    for contact in contacts {
        work.checkpoint()?;
        let terminals = contact
            .terminals
            .iter()
            .map(|terminal| {
                let name = terminal.name.as_deref().map_or(0, budget::text_cost);
                [budget::text_cost(&terminal.terminal), name, budget::text_cost(terminal.electrical_type.as_str()), 64]
                    .into_iter()
                    .fold(0, usize::saturating_add)
            })
            .fold(64, usize::saturating_add);
        let bytes = Budget::finding_bytes(&contact.symbol, &contact.source, Some(&contact.unit), "", 0).saturating_add(terminals);
        let key = SubjectKey::Contact {
            symbol: &contact.symbol,
            unit: &contact.unit,
            at_nm: contact.at_nm,
            terminals: &contact.terminals,
            source: &contact.source,
        };
        listing.offer(RuleId::SymbolContactMixed, key, None, bytes, || {
            let subject = Subject::Contact {
                symbol: contact.symbol.clone(),
                unit: contact.unit.clone(),
                at_nm: contact.at_nm,
                terminals: contact.terminals.clone(),
                source: contact.source.clone(),
            };
            Finding::new(RuleId::SymbolContactMixed, subject, contact.groups, Vec::new())
        })?;
    }
    Ok(listing.finish())
}

/// The report-order key of a package pad subject, borrowed from the package.
fn package_pad<'a>(package: &'a PackageCapture, number: &'a str) -> SubjectKey<'a> {
    SubjectKey::PackagePad { part: &package.part, package: &package.package, number, source: &package.source }
}

/// Immutable catalog snapshot used to run the command off the editor thread.
pub struct Job(Arc<Catalog>);

impl Job {
    pub(super) fn new(catalog: Arc<Catalog>) -> Self {
        Self(catalog)
    }

    /// Validate and run the same read-only command as headless execution, with cooperative cancellation.
    pub fn run(self, params: &Value, cancel: Arc<AtomicBool>) -> Result<Value, CommandError> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CommandError::Unavailable(CheckError::Cancelled.to_string()));
        }
        let command = crate::command(CHECK).ok_or_else(|| CommandError::Unknown(CHECK.into()))?;
        crate::check_params(command, params)?;
        execute(params, &self.0, Some(cancel))
    }
}

/// Distinguish an aborted worker from a refusal caused by the request's data.
fn command_failure<T>(result: Result<T, CheckError>) -> Result<T, CommandError> {
    result.map_err(|error| match error {
        CheckError::Cancelled => CommandError::Unavailable(error.to_string()),
        error => CommandError::InvalidParams(error.to_string()),
    })
}

/// Decode validated `library.check` parameters, capture once and return the serialized report.
pub(crate) fn execute(params: &Value, catalog: &Catalog, cancel: Option<Arc<AtomicBool>>) -> Result<Value, CommandError> {
    let invalid = |error: serde_json::Error| CommandError::InvalidParams(error.to_string());
    let mut work = Budget::work(MAX_WORK).with_cancel(cancel.clone());
    command_failure(work.checkpoint())?;
    let documents = Documents::deserialize(&params["documents"]).map_err(invalid)?;
    let item =
        params.get("item").map(|item| Item::decode(&serde_json::to_vec(item).map_err(invalid)?).map_err(CommandError::InvalidParams)).transpose()?;
    let record = params.get("record").map(Record::deserialize).transpose().map_err(invalid)?;
    let options = Options {
        stage: params.get("stage").map(Stage::deserialize).transpose().map_err(invalid)?.unwrap_or_default(),
        severity: params.get("severity").map(BTreeMap::deserialize).transpose().map_err(invalid)?.unwrap_or_default(),
    };
    let mut output = Budget::report(MAX_REPORT_BYTES).with_cancel(cancel);
    let paste = match params.get("paste") {
        Some(value) if value.is_object() => PasteOptions::deserialize(value).map_err(invalid)?,
        Some(_) => return Err(CommandError::InvalidParams("paste must be a JSON object".into())),
        None => PasteOptions::default(),
    };
    let capture = command_failure(Capture::with_paste(&documents, item.as_ref(), record.as_ref(), catalog, &mut work, &mut output, paste))?;
    let report = command_failure(check_with(&capture, &options, RULES))?;
    serde_json::to_value(report).map_err(invalid)
}

#[cfg(test)]
mod tests;
