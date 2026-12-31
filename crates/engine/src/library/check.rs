//! Read-only library checks: typed findings over exactly authored pad occurrences, package maps
//! and the contacts of symbol units.
//!
//! Strict loaders, editors and publication keep refusing every structural defect reported here.
//! The check only explains one: it decodes the transported documents structurally, keeps every
//! authored pad in its authored order without deduplication, and reports each defect with its
//! measured value, limit and basis. Geometry and footprint rules measure pads, courtyards,
//! silkscreen and orientation marks that the native format accepts and cite the standard clause
//! or project rule behind their limit. It writes no file, changes no project and records no history step.
mod assignments;
mod budget;
mod curves;
use curves::CircularPath;
mod handoff;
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
        compound_pad::Primitive as CompoundPrimitive,
        definition::{
            Artwork, CircularNpth, CopperBinding, FootprintDefinition, GraphicPurpose, GraphicRect, MAX_ARTWORK as NATIVE_MAX_ARTWORK,
            MAX_MECHANICAL_HOLES, MAX_OFFSET_NM, PadShape, RectPad, SilkPath,
        },
        fabrication::opening_area::{self, Area},
        geometry::Contour,
        pad_process::Process,
        padstack::{LandGeometry, LayerFeature, OffsetLand},
        user_artwork,
    },
    library_graphics::{Fill, Geometry},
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
/// Technical graphic rectangles in one captured footprint, the native format's own limit.
pub const MAX_GRAPHICS: usize = 64;
/// Parameterized artwork objects in one captured footprint, the native format's own limit.
pub const MAX_ARTWORK: usize = NATIVE_MAX_ARTWORK;
/// Silkscreen centerline paths in one captured footprint, the native format's own limit.
pub const MAX_SILKSCREEN: usize = 64;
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
/// Default silkscreen ink width when a footprint graphic carries only a centreline, matching
/// `board::silkscreen::Settings::default().stroke_width_nm` (0.15 mm).
pub const DEFAULT_SILK_STROKE_NM: i64 = 150_000;
/// Minimum signed courtyard enclosure margin around all lands and fabrication body outlines:
/// IPC-7351 (2005) 3.1.5.4 requires the courtyard to enclose both without protrusion.
pub const MIN_COURTYARD_ENCLOSURE_NM: i64 = 0;
/// Minimum ink-to-land clearance for silkscreen markings: IPC-2221A (2003) 4.6 keeps marking ink
/// off solderable copper lands.
pub const MIN_SILK_PAD_CLEARANCE_NM: i64 = 0;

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

/// The pads, non-plated holes, technical graphics and inherited process settings of one exact
/// footprint revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FootprintCapture {
    pub reference: Reference,
    pub source: CaptureSource,
    pub pads: Vec<PadOccurrence>,
    /// Non-plated holes in authored order; a land around one has an unsupported annular ring.
    pub holes: Vec<HoleOccurrence>,
    /// Technical rectangles (fabrication, silkscreen, courtyard) in authored order.
    pub graphics: Vec<GraphicRect>,
    /// Parameterized artwork (fabrication, silkscreen, courtyard) in authored order.
    pub artwork: Vec<Artwork>,
    /// Mounting-side copper outlines by owner pad, in footprint coordinates.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mounting_copper: BTreeMap<String, Vec<Vec<Point>>>,
    /// Independent mounting-face paste shapes may cover a land with no pad-owned paste.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mounting_paste_artwork: Vec<user_artwork::Artwork>,
    /// Silkscreen centreline paths in authored order.
    pub silkscreen: Vec<SilkPath>,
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
    /// A footprint defines no courtyard outline.
    #[serde(rename = "footprint.courtyard.missing")]
    FootprintCourtyardMissing,
    /// A footprint's courtyard does not enclose every land and fabrication outline.
    #[serde(rename = "footprint.courtyard.enclosure")]
    FootprintCourtyardEnclosure,
    /// Silkscreen ink overlaps a solderable copper land.
    #[serde(rename = "pad.silkscreen.overlap")]
    PadSilkscreenOverlap,
    /// A multi-pad footprint has neither a distinct pin-1 land nor an orientation mark near pin 1.
    #[serde(rename = "footprint.pin1.missing")]
    FootprintPin1Missing,
    /// An exposed surface pad's mounting-side paste coverage is outside the configured band.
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
            Self::FootprintCourtyardEnclosure => "footprint.courtyard.enclosure",
            Self::PadSilkscreenOverlap => "pad.silkscreen.overlap",
            Self::FootprintPin1Missing => "footprint.pin1.missing",
            Self::PastePadCoverage => "paste.pad.coverage",
        }
    }

    /// Repetition rules allow at most one, presence rules require at least one, ring and
    /// clearance limits are inclusive, and the paste ratio must exceed its limit. Configurable
    /// paste rules supply limits from [`PasteOptions`] through [`Finding::with_limit`] (coverage)
    /// or [`Finding::with_limit_and_basis`] (area ratio).
    fn limit(self) -> Limit {
        let (value, unit, comparator) = match self {
            Self::PadNumberRepeated | Self::PackagePadRepeated | Self::SymbolContactMixed => (1, Unit::Count, Comparator::Max),
            Self::PackageTerminalUnmapped
            | Self::PackagePadUnaccounted
            | Self::PackagePadNotInFootprint
            | Self::FootprintCourtyardMissing
            | Self::FootprintPin1Missing => (1, Unit::Count, Comparator::Min),
            Self::PadAnnularRingPlated => (MIN_PLATED_RING_NM, Unit::Nm, Comparator::Min),
            Self::HoleAnnularRingNonPlated => (MIN_NON_PLATED_RING_NM, Unit::Nm, Comparator::Min),
            Self::PadPasteAreaRatio => (MIN_AREA_RATIO_PER_MILLE, Unit::PerMille, Comparator::ExclusiveMin),
            Self::FootprintCourtyardEnclosure => (MIN_COURTYARD_ENCLOSURE_NM, Unit::Nm, Comparator::Min),
            Self::PadSilkscreenOverlap => (MIN_SILK_PAD_CLEARANCE_NM, Unit::Nm, Comparator::Min),
            Self::PastePadCoverage => (i64::from(DEFAULT_COVERAGE_MAX_PPM), Unit::Ppm, Comparator::Max),
        };
        Limit { value, unit, comparator }
    }

    /// The project rule or the standard clause each check enforces, with the edition in our pack.
    fn basis(self) -> Basis {
        match self {
            Self::PadNumberRepeated => Basis::ProjectRule { doc: "docs/libraries/footprint-schema.md", section: "Semantic validation" },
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
            Self::FootprintCourtyardMissing => {
                Basis::Standard { doc: "IPC-7351", edition: "2005", clause: "3.1.5.4", table: None, condition: "every land pattern has a courtyard" }
            }
            Self::FootprintCourtyardEnclosure => Basis::Standard {
                doc: "IPC-7351",
                edition: "2005",
                clause: "3.1.5.4",
                table: None,
                condition: "courtyard encloses all lands and component body outlines",
            },
            Self::PadSilkscreenOverlap => Basis::Standard {
                doc: "IPC-2221A",
                edition: "2003",
                clause: "4.6",
                table: None,
                condition: "marking ink off solderable copper lands (0.15 mm default stroke where unstated)",
            },
            Self::FootprintPin1Missing => Basis::Standard {
                doc: "IPC-2221A",
                edition: "2003",
                clause: "10.2.4",
                table: None,
                condition: "multi-pad footprint (3 or more pads) has a distinct pin-1 land shape or an unambiguous orientation mark near pin 1",
            },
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
    /// Minimum allowed mounting-side paste coverage for an exposed pad, in ppm (default 500,000 = 50%).
    pub coverage_min_ppm: u32,
    /// Maximum allowed mounting-side paste coverage for an exposed pad, in ppm (default 800,000 = 80%).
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
/// courtyard, silkscreen, pin-1 and exposed-pad paste coverage rules are design guidance the
/// native format accepts, so they are warnings an override may lower or raise. Every rule runs
/// at every stage.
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
    Rule { id: RuleId::FootprintCourtyardEnclosure, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::PadSilkscreenOverlap, severity: Severity::Warning, stages: ALL_STAGES, required: false },
    Rule { id: RuleId::FootprintPin1Missing, severity: Severity::Warning, stages: ALL_STAGES, required: false },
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
    /// Raw coverage of a tiny land can exceed even the unsigned JSON integer range.
    #[serde(serialize_with = "serialize_measurement")]
    pub value: i128,
    pub unit: Unit,
}

/// Match `pcb.inspect_pad_openings`: keep ordinary measurements numeric, and preserve
/// the exact decimal for values that cannot be represented by a serde_json integer.
fn serialize_measurement<S: serde::Serializer>(value: &i128, serializer: S) -> Result<S::Ok, S::Error> {
    if (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(value) {
        serializer.serialize_i128(*value)
    } else {
        json!({"status":"overflow","decimal":value.to_string()}).serialize(serializer)
    }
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

impl Limit {
    /// Compare before rounding to the integral value carried in the report.
    fn broken_by(self, value: f64) -> bool {
        let limit = self.value as f64;
        match self.comparator {
            Comparator::Min => value < limit,
            Comparator::Max => value > limit,
            Comparator::ExclusiveMin => value <= limit,
        }
    }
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

/// Zero-based position in the footprint's authored graphics or artwork sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FabricationRef {
    Graphic { index: usize },
    Artwork { index: usize },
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
    /// Fabrication items outside the courtyard, grouped by authored sequence.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fabrication: Vec<FabricationRef>,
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
        Self {
            rule,
            severity: Severity::Error,
            subject,
            occurrences,
            fabrication: Vec::new(),
            measured: Quantity { value: value.into(), unit: limit.unit },
            limit,
            basis: rule.basis(),
        }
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
        Self { rule, severity: Severity::Error, subject, occurrences, fabrication: Vec::new(), measured, limit, basis }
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
    /// Check the native text of each footprint, symbol and part, keeping the source path even
    /// for a release record. Other kinds own no pads or package maps and are not decoded.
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
            let Some((kind @ ("footprints" | "symbols" | "parts"), _)) = path.split_once('/') else { continue };
            let decoded = super::revision_change::decode_source_record(path, text).map_err(|reason| malformed(&reason))?;
            let text = decoded.as_ref().map_or(text.as_str(), |(_, native)| native.as_str());
            if kind == "footprints" {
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
            } else if kind == "symbols" {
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
            } else {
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

struct FootprintGraphics<'a, R, A, S>
where
    R: Iterator<Item = &'a GraphicRect>,
    A: Iterator<Item = &'a Artwork>,
    S: Iterator<Item = &'a SilkPath>,
{
    graphics: R,
    artwork: A,
    layer_artwork: &'a [user_artwork::Artwork],
    silkscreen: S,
    courtyard_required: bool,
    has_courtyard: bool,
}

/// Keep every pad, non-plated hole and graphic in authored order and number same-number pads.
fn capture_footprint<'a>(
    reference: Reference,
    source: CaptureSource,
    pads: impl Iterator<Item = (u64, &'a RectPad)>,
    holes: impl Iterator<Item = (u64, &'a CircularNpth)>,
    graphic_input: FootprintGraphics<
        'a,
        impl Iterator<Item = &'a GraphicRect>,
        impl Iterator<Item = &'a Artwork>,
        impl Iterator<Item = &'a SilkPath>,
    >,
    process: Option<Process>,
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
    let mut captured_graphics = Vec::new();
    for graphic in graphic_input.graphics {
        if captured_graphics.len() == MAX_GRAPHICS {
            return Err(CheckError::TooLarge { what: what("Graphics"), limit: MAX_GRAPHICS });
        }
        work.charge(64)?;
        captured_graphics.push(graphic.clone());
    }
    let mut captured_artwork = Vec::new();
    for item in graphic_input.artwork {
        if captured_artwork.len() == MAX_ARTWORK {
            return Err(CheckError::TooLarge { what: what("Artwork"), limit: MAX_ARTWORK });
        }
        work.charge(64)?;
        match &item.graphic.geometry {
            Geometry::Polyline { points, .. } => work.charge(16usize.saturating_mul(points.len()))?,
            Geometry::Text { text, .. } => work.text(text)?,
            _ => {}
        }
        captured_artwork.push(item.clone());
    }
    let mut captured_silkscreen = Vec::new();
    for path in graphic_input.silkscreen {
        if captured_silkscreen.len() == MAX_SILKSCREEN {
            return Err(CheckError::TooLarge { what: what("Silkscreen paths"), limit: MAX_SILKSCREEN });
        }
        work.charge(64usize.saturating_add(16usize.saturating_mul(path.points.len())))?;
        captured_silkscreen.push(path.clone());
    }
    Ok(FootprintCapture {
        reference,
        source,
        pads: occurrences,
        holes: captured,
        graphics: captured_graphics,
        artwork: captured_artwork,
        mounting_copper: paste::capture_copper(graphic_input.layer_artwork, work)?,
        mounting_paste_artwork: paste::capture_paste_artwork(graphic_input.layer_artwork, work)?,
        silkscreen: captured_silkscreen,
        courtyard_required: graphic_input.courtyard_required,
        has_courtyard: graphic_input.has_courtyard,
        process,
    })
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
    capture_footprint(
        reference,
        source,
        pads,
        holes,
        FootprintGraphics {
            graphics: definition.graphics.iter(),
            artwork: definition.artwork.iter(),
            layer_artwork: &definition.layer_artwork,
            silkscreen: definition.silkscreen.iter(),
            courtyard_required: definition.courtyard_required,
            has_courtyard: definition.has_courtyard(),
        },
        definition.process,
        work,
    )
}

/// Capture the pads, non-plated holes and graphics of a footprint authoring draft.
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
    let graphics = item.objects.values().filter_map(|primitive| match primitive {
        Primitive::Outline { graphic } => Some(graphic),
        _ => None,
    });
    let artwork = item.objects.values().filter_map(|primitive| match primitive {
        Primitive::Artwork { artwork } => Some(artwork),
        _ => None,
    });
    let silkscreen = item.objects.values().filter_map(|primitive| match primitive {
        Primitive::Silkscreen { path } => Some(path),
        _ => None,
    });
    let reference = Reference { library: item.library.clone(), id: item.id.clone(), revision: item.revision };
    capture_footprint(
        reference,
        CaptureSource::Draft,
        pads,
        holes,
        FootprintGraphics {
            graphics,
            artwork,
            layer_artwork: &item.layer_artwork,
            silkscreen,
            courtyard_required: item.courtyard_required,
            has_courtyard: item.has_courtyard(),
        },
        item.process,
        work,
    )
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
            if ratio <= f64::from(min_per_mille) { Some(ratio.floor() as i64) } else { None }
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
                    if area > 0. && perimeter > 0. { Some(1000. * area / (perimeter * foil)) } else { None }
                })
                .reduce(f64::min)?;
            if ratio <= f64::from(min_per_mille) { Some(ratio.floor() as i64) } else { None }
        }
    }
}

/// Resolved paste apertures of one captured pad: explicit windowed paste openings,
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

/// Annular-ring, paste area-ratio, courtyard, silkscreen and pin-1 findings for one footprint,
/// offered directly into `listing` under the work cancellation checkpoints and report byte budget.
fn geometry_findings(
    footprint: &FootprintCapture,
    paste_options: &PasteOptions,
    work: &mut Budget,
    listing: &mut Listing<'_>,
) -> Result<(), CheckError> {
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
                Finding::with_limit_and_basis(paste, subject, Quantity { value: value.into(), unit: Unit::PerMille }, limit, basis, vec![occ_ref])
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
    courtyard_findings(footprint, work, listing)?;
    silkscreen_findings(footprint, work, listing)?;
    pin1_findings(footprint, work, listing)
}

/// Radius of the rounded corners that make up a rectangular, rounded-rectangular, circular or
/// oval land outline.
fn land_corner_radius_nm(geometry: &LandGeometry) -> f64 {
    let half_short = geometry.width_nm.min(geometry.height_nm) as f64 / 2.;
    match geometry.shape {
        PadShape::Rectangle
        | PadShape::Polygon { .. }
        | PadShape::Compound { .. }
        | PadShape::ChamferedRectangle { .. }
        | PadShape::Trapezoid { .. } => 0.,
        PadShape::RoundedRectangle => (geometry.corner_radius_nm as f64).clamp(0., half_short),
        PadShape::Oval | PadShape::Circle => half_short,
    }
}

/// One line or circular arc segment on the exact boundary of an analytic land.
#[derive(Clone, Copy)]
enum LandBoundaryEdge {
    Line((f64, f64), (f64, f64)),
    Arc { center: (f64, f64), radius: f64, start_angle: f64, sweep: f64 },
}

impl LandBoundaryEdge {
    /// Return the start and end coordinates of this line or arc boundary edge in footprint space.
    fn endpoints(self) -> [(f64, f64); 2] {
        match self {
            Self::Line(a, b) => [a, b],
            Self::Arc { center, radius, start_angle, sweep } => {
                let end = start_angle + sweep;
                [
                    (center.0 + radius * start_angle.cos(), center.1 + radius * start_angle.sin()),
                    (center.0 + radius * end.cos(), center.1 + radius * end.sin()),
                ]
            }
        }
    }

    /// Return the geometric midpoint of this line or arc boundary edge in footprint space.
    fn midpoint(self) -> (f64, f64) {
        match self {
            Self::Line(a, b) => ((a.0 + b.0) / 2., (a.1 + b.1) / 2.),
            Self::Arc { center, radius, start_angle, sweep } => {
                let mid = start_angle + sweep / 2.;
                (center.0 + radius * mid.cos(), center.1 + radius * mid.sin())
            }
        }
    }
}

/// Whether `target` (radians) lies on the directed arc starting at `start` with signed `sweep`.
fn arc_contains_angle(start: f64, sweep: f64, target: f64) -> bool {
    if sweep.abs() >= std::f64::consts::TAU - 1e-12 {
        return true;
    }
    if sweep >= 0. {
        (target - start).rem_euclid(std::f64::consts::TAU) <= sweep + 1e-12
    } else {
        (start - target).rem_euclid(std::f64::consts::TAU) <= -sweep + 1e-12
    }
}

/// Convert a planar boundary loop of lines and arcs into directed `LandBoundaryEdge` pieces.
fn collect_boundary_edges(loop_edges: &[pcbcraft_geometry::planar::Edge], out: &mut Vec<LandBoundaryEdge>) {
    use pcbcraft_geometry::planar::Edge as PlanarEdge;
    let start_of = |edge: &PlanarEdge| match *edge {
        PlanarEdge::Line { start_nm } | PlanarEdge::Arc { start_nm, .. } => (start_nm[0], start_nm[1]),
    };
    for (index, edge) in loop_edges.iter().enumerate() {
        match *edge {
            PlanarEdge::Line { start_nm } => {
                let next = start_of(&loop_edges[(index + 1) % loop_edges.len()]);
                out.push(LandBoundaryEdge::Line((start_nm[0], start_nm[1]), next));
            }
            PlanarEdge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                let start_angle = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                out.push(LandBoundaryEdge::Arc { center: (center_nm[0], center_nm[1]), radius: radius_nm, start_angle, sweep: sweep_rad });
            }
        }
    }
}

/// Charge for constructing the geometry of a pad land before invoking planar boolean operations.
fn land_build_work(shape: &PadShape) -> usize {
    match shape {
        PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Circle | PadShape::Oval => 1,
        PadShape::Polygon { points, .. } => points.len().max(1),
        PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => 32,
        PadShape::Compound { geometry, .. } => geometry
            .primitives
            .iter()
            .map(|primitive| match primitive {
                CompoundPrimitive::Polygon { points, .. } => 16usize.saturating_add(points.len().saturating_mul(4)),
                CompoundPrimitive::Line { .. } | CompoundPrimitive::Arc { .. } | CompoundPrimitive::Circle { .. } => 16,
            })
            .fold(32usize, usize::saturating_add),
    }
}

/// One resolved external copper land in footprint coordinates, preserving the native geometry of
/// every `PadShape` variant (rectangles, rounded rectangles, circles, ovals, polygons, compound,
/// chamfered rectangles and trapezoids).
enum MeasuredLand {
    RoundedRect {
        center: Point,
        width_nm: i64,
        height_nm: i64,
        rotation: u16,
        radius_nm: f64,
    },
    Polygon {
        vertices: Vec<(f64, f64)>,
        radius_nm: f64,
    },
    Analytic {
        regions: pcbcraft_geometry::planar::Regions,
        outer_edges: Vec<LandBoundaryEdge>,
        all_edges: Vec<LandBoundaryEdge>,
        island_anchors: Vec<(f64, f64)>,
    },
}

impl MeasuredLand {
    /// Build a footprint-local measurable land from a placed `OffsetLand`.
    ///
    /// Returns `Ok(None)` when the offset center overflows, dimensions are non-positive, or the
    /// native contour/regions cannot be resolved. Propagates `CheckError` when charging the
    /// geometry construction cost exhausts `work` or detects cancellation.
    fn from_offset(pad: &RectPad, land: OffsetLand, work: &mut Budget) -> Result<Option<Self>, CheckError> {
        let Some(center) = land.center(pad.center) else {
            return Ok(None);
        };
        let geometry = land.geometry;
        if geometry.width_nm <= 0 || geometry.height_nm <= 0 {
            return Ok(None);
        }
        let rounded = || Self::RoundedRect {
            center,
            width_nm: geometry.width_nm,
            height_nm: geometry.height_nm,
            rotation: geometry.rotation,
            radius_nm: land_corner_radius_nm(&geometry),
        };
        // Odd spans put the extra nanometre on the positive local edge (or round the native
        // core separately). Non-cardinal rotations also project each native corner onto the
        // integer grid separately. Circles always keep an exact radius centered at `center`.
        let symmetric = geometry.width_nm % 2 == 0 && geometry.height_nm % 2 == 0 && geometry.rotation.is_multiple_of(90);
        match &geometry.shape {
            PadShape::Circle => Ok(Some(rounded())),
            PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Oval if symmetric => Ok(Some(rounded())),
            PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Oval | PadShape::Polygon { .. } => {
                work.charge(land_build_work(&geometry.shape))?;
                let Some(contour) = geometry.footprint_contour(center) else {
                    return Ok(None);
                };
                let vertices: Vec<(f64, f64)> = contour.vertices().iter().map(|p| (p.x_nm as f64, p.y_nm as f64)).collect();
                if vertices.len() < 3 {
                    return Ok(None);
                }
                Ok(Some(Self::Polygon { vertices, radius_nm: contour.radius }))
            }
            PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
                work.charge(land_build_work(&geometry.shape))?;
                let Some(contour) = geometry.footprint_contour(center) else {
                    return Ok(None);
                };
                let Some(regions) = contour.resolved_regions().cloned() else {
                    return Ok(None);
                };
                Self::from_regions(regions, work)
            }
        }
    }

    /// Extract outer, hole, and island-anchor geometry from planar `regions`.
    ///
    /// Returns `Ok(None)` if boundary extraction fails or yields no outer edges. Propagates
    /// `CheckError` if charging the extracted edge count exhausts `work` or detects cancellation.
    fn from_regions(regions: pcbcraft_geometry::planar::Regions, work: &mut Budget) -> Result<Option<Self>, CheckError> {
        let Ok(boundaries) = regions.boundaries() else {
            return Ok(None);
        };
        let mut outer_edges = Vec::new();
        let mut all_edges = Vec::new();
        let mut island_anchors = Vec::with_capacity(boundaries.len());
        for boundary in &boundaries {
            let before = outer_edges.len();
            collect_boundary_edges(&boundary.outer, &mut outer_edges);
            collect_boundary_edges(&boundary.outer, &mut all_edges);
            if let Some(first) = outer_edges.get(before) {
                island_anchors.push(first.endpoints()[0]);
            }
            for hole in &boundary.holes {
                collect_boundary_edges(hole, &mut all_edges);
            }
        }
        if outer_edges.is_empty() {
            return Ok(None);
        }
        work.charge(all_edges.len())?;
        Ok(Some(Self::Analytic { regions, outer_edges, all_edges, island_anchors }))
    }

    /// Relative per-query work cost: `1` for rounded rectangles, vertex count for polygons, and
    /// boundary edge count for analytic lands.
    fn work_units(&self) -> usize {
        match self {
            Self::RoundedRect { .. } => 1,
            Self::Polygon { vertices, .. } => vertices.len().max(1),
            Self::Analytic { all_edges, .. } => all_edges.len().max(1),
        }
    }

    /// At least one point in each connected component of this land.
    fn anchor_points(&self) -> Vec<(f64, f64)> {
        match self {
            Self::RoundedRect { center, .. } => vec![(center.x_nm as f64, center.y_nm as f64)],
            Self::Polygon { vertices, .. } => vertices.first().copied().into_iter().collect(),
            Self::Analytic { island_anchors, .. } => island_anchors.clone(),
        }
    }
}

/// Exact cosine and sine for quarter turns, avoiding trig drift at 0/90/180/270 degrees.
fn cos_sin_deg(degrees: u16) -> (f64, f64) {
    match degrees % 360 {
        0 => (1., 0.),
        90 => (0., 1.),
        180 => (-1., 0.),
        270 => (0., -1.),
        other => {
            let angle = f64::from(other).to_radians();
            (angle.cos(), angle.sin())
        }
    }
}

/// Rotate a local offset into footprint coordinates, matching `board::rotate` in floating point.
fn rotate_f64(x: f64, y: f64, degrees: u16) -> (f64, f64) {
    let (cos, sin) = cos_sin_deg(degrees);
    (x * cos + y * sin, y * cos - x * sin)
}

/// Undo `board::rotate` so a point moves from footprint coordinates into a rotated local frame.
fn unrotate_f64(x: f64, y: f64, degrees: u16) -> (f64, f64) {
    let (cos, sin) = cos_sin_deg(degrees);
    (x * cos - y * sin, x * sin + y * cos)
}

/// The four footprint-local corners of a technical rectangle, in perimeter order.
fn rect_corners(rect: &GraphicRect) -> [(f64, f64); 4] {
    let (cx, cy) = (rect.center.x_nm as f64, rect.center.y_nm as f64);
    let (hw, hh) = (rect.width_nm as f64 / 2., rect.height_nm as f64 / 2.);
    let corner = |lx: f64, ly: f64| {
        let (rx, ry) = rotate_f64(lx, ly, rect.rotation);
        (cx + rx, cy + ry)
    };
    [corner(-hw, -hh), corner(hw, -hh), corner(hw, hh), corner(-hw, hh)]
}

/// A footprint-local line segment between two floating-point endpoints.
type Edge = ((f64, f64), (f64, f64));

/// Closed positive-area 2D region used for courtyard enclosure and filled silkscreen overlap.
enum ClosedRegion {
    Rect { center: (f64, f64), half_w: f64, half_h: f64, rotation: u16 },
    Circle { center: (f64, f64), radius: f64 },
    Polygon(Vec<(f64, f64)>),
}

impl ClosedRegion {
    /// Extract a closed, positive-area region from parameterized artwork geometry, returning `None`
    /// for open strokes, text or degenerate zero-area shapes.
    fn from_geometry(geometry: &Geometry) -> Option<Self> {
        match geometry {
            Geometry::Rectangle { min, max } if max.x_nm > min.x_nm && max.y_nm > min.y_nm => Some(Self::Rect {
                center: ((min.x_nm as f64 + max.x_nm as f64) / 2., (min.y_nm as f64 + max.y_nm as f64) / 2.),
                half_w: (max.x_nm as f64 - min.x_nm as f64) / 2.,
                half_h: (max.y_nm as f64 - min.y_nm as f64) / 2.,
                rotation: 0,
            }),
            Geometry::Circle { center, radius_nm } if *radius_nm > 0 => {
                Some(Self::Circle { center: (center.x_nm as f64, center.y_nm as f64), radius: *radius_nm as f64 })
            }
            Geometry::Polyline { points, closed: true } if polygon_area_twice(points) > 0. => {
                Some(Self::Polygon(points.iter().map(|p| (p.x_nm as f64, p.y_nm as f64)).collect()))
            }
            _ => None,
        }
    }

    /// Per-query work cost of scanning this region (`1` for rectangles/circles, vertex count for polygons).
    fn scan_units(&self) -> usize {
        match self {
            Self::Polygon(vertices) => vertices.len(),
            _ => 1,
        }
    }

    /// A boundary vertex cannot distinguish coincident fills from mere edge contact.
    fn sample_point(&self) -> Option<(f64, f64)> {
        match self {
            Self::Rect { center, .. } | Self::Circle { center, .. } => Some(*center),
            Self::Polygon(vertices) => {
                // Between the two lowest distinct vertex heights a simple polygon has no
                // horizontal edges or vertices. Its first two crossings bracket interior,
                // even for concave outlines whose centroid lies outside the fill.
                let low = vertices.iter().map(|p| p.1).reduce(f64::min)?;
                let next = vertices.iter().map(|p| p.1).filter(|&y| y > low).reduce(f64::min)?;
                let y = (low + next) / 2.;
                let (mut left, mut right) = (f64::INFINITY, f64::INFINITY);
                for (a, b) in polygon_edges(vertices) {
                    if (a.1 > y) != (b.1 > y) {
                        let x = a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1);
                        if x < left {
                            right = left;
                            left = x;
                        } else {
                            right = right.min(x);
                        }
                    }
                }
                let sample = ((left + right) / 2., y);
                (right.is_finite() && self.signed_margin(sample) > 0.).then_some(sample)
            }
        }
    }

    /// Signed margin from `point` inward from the region boundary (positive inside, negative outside).
    fn signed_margin(&self, point: (f64, f64)) -> f64 {
        match self {
            Self::Rect { center, half_w, half_h, rotation } => {
                let (lx, ly) = unrotate_f64(point.0 - center.0, point.1 - center.1, *rotation);
                (half_w - lx.abs()).min(half_h - ly.abs())
            }
            Self::Circle { center, radius } => radius - (point.0 - center.0).hypot(point.1 - center.1),
            Self::Polygon(vertices) => polygon_signed_margin(vertices, point),
        }
    }

    /// Exact signed margin of a measurable land inside a single rectangle courtyard.
    fn rect_pad_margin(center: (f64, f64), half_w: f64, half_h: f64, rotation: u16, pad: &MeasuredLand) -> f64 {
        let point_margin = |pt: (f64, f64), pad_radius: f64| {
            let (lx, ly) = unrotate_f64(pt.0 - center.0, pt.1 - center.1, rotation);
            (half_w - (lx.abs() + pad_radius)).min(half_h - (ly.abs() + pad_radius))
        };
        match pad {
            MeasuredLand::RoundedRect { center: pad_center, width_nm, height_nm, rotation: pad_rot, radius_nm } => {
                let (lx, ly) = unrotate_f64(pad_center.x_nm as f64 - center.0, pad_center.y_nm as f64 - center.1, rotation);
                let rel_deg = (360 + i32::from(pad_rot % 360) - i32::from(rotation % 360)).rem_euclid(360) as u16;
                let (cos, sin) = cos_sin_deg(rel_deg);
                let (cos, sin) = (cos.abs(), sin.abs());
                let inner_w = *width_nm as f64 / 2. - *radius_nm;
                let inner_h = *height_nm as f64 / 2. - *radius_nm;
                let extent_x = inner_w * cos + inner_h * sin + *radius_nm;
                let extent_y = inner_w * sin + inner_h * cos + *radius_nm;
                (half_w - (lx.abs() + extent_x)).min(half_h - (ly.abs() + extent_y))
            }
            MeasuredLand::Polygon { vertices, radius_nm } => vertices.iter().map(|&pt| point_margin(pt, *radius_nm)).fold(f64::INFINITY, f64::min),
            MeasuredLand::Analytic { outer_edges, .. } => {
                let cardinals = [(1., 0.), (-1., 0.), (0., 1.), (0., -1.)].map(|(dx, dy)| {
                    let (wx, wy) = rotate_f64(dx, dy, rotation);
                    (wx, wy, wy.atan2(wx))
                });
                let mut best = f64::INFINITY;
                for &edge in outer_edges {
                    for pt in edge.endpoints() {
                        best = best.min(point_margin(pt, 0.));
                    }
                    if let LandBoundaryEdge::Arc { center: ac, radius, start_angle, sweep } = edge {
                        for (wx, wy, angle) in cardinals {
                            if arc_contains_angle(start_angle, sweep, angle) {
                                best = best.min(point_margin((ac.0 + radius * wx, ac.1 + radius * wy), 0.));
                            }
                        }
                    }
                }
                best
            }
        }
    }

    /// Exact signed margin of a measurable land inside a single circular courtyard.
    fn circle_pad_margin(center: (f64, f64), radius: f64, pad: &MeasuredLand) -> f64 {
        match pad {
            MeasuredLand::RoundedRect { center: pad_center, width_nm, height_nm, rotation, radius_nm } => {
                let (lx, ly) = unrotate_f64(center.0 - pad_center.x_nm as f64, center.1 - pad_center.y_nm as f64, *rotation);
                let inner_w = *width_nm as f64 / 2. - *radius_nm;
                let inner_h = *height_nm as f64 / 2. - *radius_nm;
                radius - ((lx.abs() + inner_w).hypot(ly.abs() + inner_h) + *radius_nm)
            }
            MeasuredLand::Polygon { vertices, radius_nm } => {
                let farthest = vertices.iter().map(|&(x, y)| (x - center.0).hypot(y - center.1) + *radius_nm).fold(0.0_f64, f64::max);
                radius - farthest
            }
            MeasuredLand::Analytic { outer_edges, .. } => {
                let mut farthest = 0.0_f64;
                for &edge in outer_edges {
                    for (x, y) in edge.endpoints() {
                        farthest = farthest.max((x - center.0).hypot(y - center.1));
                    }
                    if let LandBoundaryEdge::Arc { center: ac, radius: ar, start_angle, sweep } = edge {
                        let (dx, dy) = (ac.0 - center.0, ac.1 - center.1);
                        let dist = dx.hypot(dy);
                        if dist > 0. {
                            let far_angle = dy.atan2(dx);
                            if arc_contains_angle(start_angle, sweep, far_angle) {
                                farthest = farthest.max(dist + ar);
                            }
                        }
                    }
                }
                radius - farthest
            }
        }
    }

    /// Boundary segments of this closed region in footprint coordinates.
    fn edges(&self) -> Vec<Edge> {
        match self {
            Self::Rect { center, half_w, half_h, rotation } => {
                let corner = |lx: f64, ly: f64| {
                    let (rx, ry) = rotate_f64(lx, ly, *rotation);
                    (center.0 + rx, center.1 + ry)
                };
                let [c0, c1, c2, c3] = [corner(-*half_w, -*half_h), corner(*half_w, -*half_h), corner(*half_w, *half_h), corner(-*half_w, *half_h)];
                vec![(c0, c1), (c1, c2), (c2, c3), (c3, c0)]
            }
            Self::Circle { center, radius } => {
                let pts: Vec<(f64, f64)> = (0..CIRCLE_SAMPLES)
                    .map(|i| {
                        let a = (i as f64) * std::f64::consts::TAU / (CIRCLE_SAMPLES as f64);
                        (center.0 + *radius * a.cos(), center.1 + *radius * a.sin())
                    })
                    .collect();
                polygon_edges(&pts)
            }
            Self::Polygon(vertices) => polygon_edges(vertices),
        }
    }
}

/// Directed boundary edges of a closed polygon vertex ring.
fn polygon_edges(vertices: &[(f64, f64)]) -> Vec<Edge> {
    let Some(mut prev) = vertices.last().copied() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(vertices.len());
    for &curr in vertices {
        out.push((prev, curr));
        prev = curr;
    }
    out
}

/// Twice the unsigned area of a closed polygon via the shoelace formula; zero for degenerate shapes.
fn polygon_area_twice(points: &[Point]) -> f64 {
    if points.len() < 3 {
        return 0.;
    }
    let Some(mut prev) = points.last().copied() else {
        return 0.;
    };
    let mut sum = 0.;
    for &curr in points {
        sum += prev.x_nm as f64 * curr.y_nm as f64 - curr.x_nm as f64 * prev.y_nm as f64;
        prev = curr;
    }
    sum.abs()
}

/// Distance from `point` to the finite line segment `(a, b)`.
fn point_to_segment_dist(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if dx == 0. {
        let y = point.1.clamp(a.1.min(b.1), a.1.max(b.1));
        return (point.0 - a.0).hypot(point.1 - y);
    }
    if dy == 0. {
        let x = point.0.clamp(a.0.min(b.0), a.0.max(b.0));
        return (point.0 - x).hypot(point.1 - a.1);
    }
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0. { (((point.0 - a.0) * dx + (point.1 - a.1) * dy) / len2).clamp(0., 1.) } else { 0. };
    (point.0 - (a.0 + t * dx)).hypot(point.1 - (a.1 + t * dy))
}

/// Exact distance between two finite line segments `(a, b)` and `(c, d)`.
fn segment_segment_dist(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> f64 {
    let cross = |o: (f64, f64), u: (f64, f64), v: (f64, f64)| (u.0 - o.0) * (v.1 - o.1) - (u.1 - o.1) * (v.0 - o.0);
    let (o1, o2) = (cross(a, b, c), cross(a, b, d));
    let (o3, o4) = (cross(c, d, a), cross(c, d, b));
    if ((o1 > 0. && o2 < 0.) || (o1 < 0. && o2 > 0.)) && ((o3 > 0. && o4 < 0.) || (o3 < 0. && o4 > 0.)) {
        return 0.;
    }
    point_to_segment_dist(a, c, d).min(point_to_segment_dist(b, c, d)).min(point_to_segment_dist(c, a, b)).min(point_to_segment_dist(d, a, b))
}

/// Signed margin of `point` inside a closed polygon (positive inside, negative outside).
fn polygon_signed_margin(vertices: &[(f64, f64)], point: (f64, f64)) -> f64 {
    let Some(last) = vertices.last().copied() else {
        return f64::NEG_INFINITY;
    };
    let mut inside = false;
    let mut best_dist = f64::INFINITY;
    let mut prev = last;
    for &curr in vertices {
        best_dist = best_dist.min(point_to_segment_dist(point, prev, curr));
        let crosses = (curr.1 > point.1) != (prev.1 > point.1);
        // Interpolate from the lower end in either direction, so polygons sharing an edge
        // agree on which side of it the point lies.
        let (low, high) = if prev.1 < curr.1 { (prev, curr) } else { (curr, prev) };
        if crosses && point.0 < low.0 + (point.1 - low.1) * (high.0 - low.0) / (high.1 - low.1) {
            inside = !inside;
        }
        prev = curr;
    }
    if inside { best_dist } else { -best_dist }
}

/// Collect closed, positive-area courtyard shapes from `graphics` and `artwork`.
fn courtyard_shapes(footprint: &FootprintCapture, work: &mut Budget) -> Result<Vec<ClosedRegion>, CheckError> {
    let mut shapes = Vec::new();
    for rect in &footprint.graphics {
        work.charge(1)?;
        if rect.purpose == GraphicPurpose::Courtyard && rect.width_nm > 0 && rect.height_nm > 0 {
            shapes.push(ClosedRegion::Rect {
                center: (rect.center.x_nm as f64, rect.center.y_nm as f64),
                half_w: rect.width_nm as f64 / 2.,
                half_h: rect.height_nm as f64 / 2.,
                rotation: rect.rotation,
            });
        }
    }
    for artwork in &footprint.artwork {
        work.checkpoint()?;
        if artwork.purpose == GraphicPurpose::Courtyard {
            work.charge(graphic_work(&artwork.graphic.geometry))?;
            if let Some(region) = ClosedRegion::from_geometry(&artwork.graphic.geometry) {
                shapes.push(region);
            }
        }
    }
    Ok(shapes)
}

/// Charge a bounded path expansion before tessellating, copying points or expanding glyphs.
fn graphic_work(geometry: &Geometry) -> usize {
    match geometry {
        Geometry::Line { .. } => 2,
        Geometry::Rectangle { .. } => 4,
        Geometry::Circle { .. } | Geometry::Arc { .. } => 2 * CIRCLE_SAMPLES,
        Geometry::Polyline { points, .. } => 1usize.saturating_add(points.len().saturating_mul(2)),
        Geometry::Text { text, .. } => 1usize.saturating_add(text.len().saturating_mul(512)),
    }
}

/// Boundary sample points of a measurable land in footprint coordinates, used for non-rectangular
/// or multi-shape courtyards and filled silkscreen regions.
fn pad_boundary_points(pad: &MeasuredLand) -> Vec<(f64, f64)> {
    boundary_samples(pad, false)
}

/// Sample points along the outer boundary (and hole boundaries when `include_holes` is true)
/// of a measurable land, covering rounded endcaps and corners for dilated cores.
fn boundary_samples(pad: &MeasuredLand, include_holes: bool) -> Vec<(f64, f64)> {
    match pad {
        MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } => {
            let (cx, cy) = (center.x_nm as f64, center.y_nm as f64);
            let (hw, hh) = (*width_nm as f64 / 2., *height_nm as f64 / 2.);
            let radius = *radius_nm;
            let (iw, ih) = (hw - radius, hh - radius);
            let mut points = Vec::new();
            let to_world = |lx: f64, ly: f64| {
                let (rx, ry) = rotate_f64(lx, ly, *rotation);
                (cx + rx, cy + ry)
            };
            if radius <= 0. {
                points.extend([to_world(-hw, -hh), to_world(hw, -hh), to_world(hw, hh), to_world(-hw, hh)]);
            } else {
                for step in 0..16_u32 {
                    let angle = f64::from(step) * std::f64::consts::TAU / 16.;
                    let (dx, dy) = (angle.cos(), angle.sin());
                    let lx = iw.copysign(dx) + radius * dx;
                    let ly = ih.copysign(dy) + radius * dy;
                    points.push(to_world(lx, ly));
                }
            }
            points
        }
        MeasuredLand::Polygon { vertices, radius_nm } => {
            if *radius_nm <= 0. {
                let mut points = Vec::with_capacity(vertices.len().saturating_mul(2));
                for (a, b) in polygon_edges(vertices) {
                    points.push(a);
                    points.push(((a.0 + b.0) / 2., (a.1 + b.1) / 2.));
                }
                return points;
            }
            let edges = polygon_edges(vertices);
            let non_zero: Vec<_> = edges
                .iter()
                .filter_map(|&(a, b)| {
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let len = dx.hypot(dy);
                    (len > 0.).then_some((a, b, (dx / len, dy / len)))
                })
                .collect();
            if non_zero.is_empty() {
                let Some(&center) = vertices.first() else {
                    return Vec::new();
                };
                let mut points = Vec::with_capacity(17);
                points.push(center);
                for step in 0..16_u32 {
                    let angle = f64::from(step) * std::f64::consts::TAU / 16.;
                    points.push((center.0 + *radius_nm * angle.cos(), center.1 + *radius_nm * angle.sin()));
                }
                return points;
            }
            let signed_twice: f64 = edges.iter().map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
            let ccw = signed_twice >= 0.;
            let outward = |(ux, uy): (f64, f64)| if ccw { (uy, -ux) } else { (-uy, ux) };
            let degenerate_segment = signed_twice.abs() <= 1e-6;
            let mut points = Vec::with_capacity(non_zero.len().saturating_mul(if degenerate_segment { 7 } else { 5 }));
            for (idx, &(a, b, u)) in non_zero.iter().enumerate() {
                let n = outward(u);
                points.push(a);
                points.push((a.0 + *radius_nm * n.0, a.1 + *radius_nm * n.1));
                points.push(((a.0 + b.0) / 2. + *radius_nm * n.0, (a.1 + b.1) / 2. + *radius_nm * n.1));
                points.push((b.0 + *radius_nm * n.0, b.1 + *radius_nm * n.1));
                if degenerate_segment {
                    let diag = std::f64::consts::FRAC_1_SQRT_2;
                    points.push((b.0 + *radius_nm * u.0, b.1 + *radius_nm * u.1));
                    points.push((b.0 + *radius_nm * (u.0 + n.0) * diag, b.1 + *radius_nm * (u.1 + n.1) * diag));
                    points.push((b.0 + *radius_nm * (u.0 - n.0) * diag, b.1 + *radius_nm * (u.1 - n.1) * diag));
                } else {
                    let next_n = outward(non_zero[(idx + 1) % non_zero.len()].2);
                    let (bx, by) = (n.0 + next_n.0, n.1 + next_n.1);
                    let blen = bx.hypot(by);
                    if blen > 1e-9 {
                        points.push((b.0 + *radius_nm * bx / blen, b.1 + *radius_nm * by / blen));
                    }
                }
            }
            points
        }
        MeasuredLand::Analytic { outer_edges, all_edges, .. } => {
            let edges = if include_holes { all_edges } else { outer_edges };
            let mut points = Vec::with_capacity(edges.len().saturating_mul(4));
            for &edge in edges {
                points.push(edge.endpoints()[0]);
                points.push(edge.midpoint());
                if let LandBoundaryEdge::Arc { center, radius, start_angle, sweep } = edge
                    && sweep.abs() > std::f64::consts::FRAC_PI_2
                {
                    for fraction in [0.25, 0.75] {
                        let angle = start_angle + sweep * fraction;
                        points.push((center.0 + radius * angle.cos(), center.1 + radius * angle.sin()));
                    }
                }
            }
            points
        }
    }
}

/// Signed margin of `point` inside the union of closed courtyard regions.
fn union_courtyard_margin(shapes: &[ClosedRegion], point: (f64, f64)) -> f64 {
    shapes.iter().map(|shape| shape.signed_margin(point)).fold(f64::NEG_INFINITY, f64::max)
}

/// Coordinate rounding allowed when deciding whether a point lies on an interior courtyard seam.
const SEAM_ROUNDING_NM: f64 = 1e-6;

/// Replace a rounding-sized negative union margin with contact when the point is on an interior seam.
///
/// A point outside the union is no farther from an exposed boundary than `sqrt(2)` times its margin
/// (rectangles measure the larger axis excess). Without an exposed boundary that close, the point
/// lies where shapes meet and each shape's own margin merely rounded below zero.
fn settle_seam_margin(margin: f64, point: (f64, f64), exposed: &[ExposedBoundary], work: &mut Budget) -> Result<f64, CheckError> {
    if margin >= 0. || margin < -SEAM_ROUNDING_NM {
        return Ok(margin);
    }
    work.charge(exposed.len())?;
    let on_seam = exposed.iter().all(|boundary| boundary.distance(point) > 2. * SEAM_ROUNDING_NM);
    Ok(if on_seam { 0. } else { margin })
}

/// `union_courtyard_margin` with rounding at interior seams settled to contact.
fn settled_courtyard_margin(shapes: &[ClosedRegion], exposed: &[ExposedBoundary], point: (f64, f64), work: &mut Budget) -> Result<f64, CheckError> {
    settle_seam_margin(union_courtyard_margin(shapes, point), point, exposed, work)
}

/// Base angular subdivision count for circular courtyard boundaries (`2*pi/96` = 3.75 deg).
const CIRCLE_SAMPLES: usize = 96;

/// One exposed piece of the outer or notch boundary of a multi-shape courtyard union.
#[derive(Clone, Copy)]
enum ExposedBoundary {
    Segment(Edge),
    Arc { center: (f64, f64), radius: f64, theta0: f64, theta1: f64 },
}

impl ExposedBoundary {
    /// Unsigned distance from `point` to this finite boundary piece.
    fn distance(self, point: (f64, f64)) -> f64 {
        match self {
            Self::Segment((a, b)) => point_to_segment_dist(point, a, b),
            Self::Arc { center, radius, theta0, theta1 } => {
                let (dx, dy) = (point.0 - center.0, point.1 - center.1);
                if arc_contains_angle(theta0, theta1 - theta0, dy.atan2(dx)) {
                    return (dx.hypot(dy) - radius).abs();
                }
                let end = |theta: f64| (dx - radius * theta.cos()).hypot(dy - radius * theta.sin());
                end(theta0).min(end(theta1))
            }
        }
    }
}

/// Exact intersection parameters `t` in `(0, 1)` where segment `(a, b)` crosses circle
/// `(center, radius)`.
fn segment_circle_crossings(a: (f64, f64), b: (f64, f64), center: (f64, f64), radius: f64, out: &mut Vec<f64>) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (fx, fy) = (a.0 - center.0, a.1 - center.1);
    let qa = dx * dx + dy * dy;
    if qa <= 1e-18 {
        return;
    }
    let qb = 2. * (fx * dx + fy * dy);
    let qc = fx * fx + fy * fy - radius * radius;
    let disc = qb * qb - 4. * qa * qc;
    if disc < 0. {
        return;
    }
    let s = disc.sqrt();
    for t in [(-qb - s) / (2. * qa), (-qb + s) / (2. * qa)] {
        if t > 0. && t < 1. {
            out.push(t);
        }
    }
}

/// Exact crossing angles on circle `(c1, r1)` where it intersects circle `(c2, r2)`.
fn circle_circle_crossings(c1: (f64, f64), r1: f64, c2: (f64, f64), r2: f64, out: &mut Vec<f64>) {
    let (dx, dy) = (c2.0 - c1.0, c2.1 - c1.1);
    let d = dx.hypot(dy);
    if d <= 1e-9 || d >= r1 + r2 || d <= (r1 - r2).abs() {
        return;
    }
    let base = dy.atan2(dx);
    let cos_a = ((r1 * r1 + d * d - r2 * r2) / (2. * r1 * d)).clamp(-1., 1.);
    let delta = cos_a.acos();
    out.push((base - delta).rem_euclid(std::f64::consts::TAU));
    out.push((base + delta).rem_euclid(std::f64::consts::TAU));
}

/// Split every shape's exact boundary at crossings and collinear vertices of other shapes,
/// keeping only sub-segments and circular arcs that lie on the outer or notch boundary of the
/// union (where at least one side of the boundary lies outside the union).
fn exposed_union_boundaries(shapes: &[ClosedRegion], shape_edges: &[Vec<Edge>], work: &mut Budget) -> Result<Vec<ExposedBoundary>, CheckError> {
    let mut exposed = Vec::new();
    let union_units = shapes.iter().map(ClosedRegion::scan_units).sum::<usize>();
    for (i, shape) in shapes.iter().enumerate() {
        if let ClosedRegion::Circle { center, radius } = *shape {
            work.charge(CIRCLE_SAMPLES + 1)?;
            let mut angles = Vec::with_capacity(CIRCLE_SAMPLES + 1);
            for k in 0..=CIRCLE_SAMPLES {
                angles.push(std::f64::consts::TAU * (k as f64) / (CIRCLE_SAMPLES as f64));
            }
            for (j, other) in shapes.iter().enumerate() {
                if j == i {
                    continue;
                }
                work.charge(other.scan_units().saturating_mul(4))?;
                if let ClosedRegion::Circle { center: c2, radius: r2 } = *other {
                    circle_circle_crossings(center, radius, c2, r2, &mut angles);
                } else if let Some(other_edges) = shape_edges.get(j) {
                    let mut seg_ts = Vec::new();
                    for &(c, d) in other_edges {
                        seg_ts.clear();
                        segment_circle_crossings(c, d, center, radius, &mut seg_ts);
                        for &t in &seg_ts {
                            let p = (c.0 + t * (d.0 - c.0), c.1 + t * (d.1 - c.1));
                            angles.push((p.1 - center.1).atan2(p.0 - center.0).rem_euclid(std::f64::consts::TAU));
                        }
                        for p in [c, d] {
                            if ((p.0 - center.0).hypot(p.1 - center.1) - radius).abs() <= 1e-6 {
                                angles.push((p.1 - center.1).atan2(p.0 - center.0).rem_euclid(std::f64::consts::TAU));
                            }
                        }
                    }
                }
            }
            work.charge(sort_units(angles.len()))?;
            angles.sort_by(f64::total_cmp);
            for pair in angles.windows(2) {
                work.charge(union_units)?;
                if let [t0, t1] = pair
                    && (t1 - t0) * radius > 1e-6
                {
                    let mid = (t0 + t1) / 2.;
                    let (ux, uy) = (mid.cos(), mid.sin());
                    let eps = 0.25_f64.min((t1 - t0) * radius / 4.);
                    let outside = (center.0 + (radius + eps) * ux, center.1 + (radius + eps) * uy);
                    let covered_by_other = shapes.iter().enumerate().any(|(j, other)| j != i && other.signed_margin(outside) > 0.);
                    if !covered_by_other {
                        exposed.push(ExposedBoundary::Arc { center, radius, theta0: *t0, theta1: *t1 });
                    }
                }
            }
            continue;
        }
        let Some(edges) = shape_edges.get(i) else {
            continue;
        };
        for &(a, b) in edges {
            work.charge(2)?;
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = dx.hypot(dy);
            if len <= 1e-9 {
                continue;
            }
            let (nx, ny) = (-dy / len, dx / len);
            let mut ts = vec![0., 1.];
            for (j, other) in shapes.iter().enumerate() {
                if j == i {
                    continue;
                }
                work.charge(other.scan_units().saturating_mul(4))?;
                if let ClosedRegion::Circle { center, radius } = *other {
                    segment_circle_crossings(a, b, center, radius, &mut ts);
                } else if let Some(other_edges) = shape_edges.get(j) {
                    for &(c, d) in other_edges {
                        segment_line_cuts(a, b, c, d, &mut ts);
                    }
                }
            }
            work.charge(sort_units(ts.len()))?;
            ts.sort_by(f64::total_cmp);
            let at = |t: f64| (a.0 + t * dx, a.1 + t * dy);
            for pair in ts.windows(2) {
                work.charge(union_units.saturating_mul(2))?;
                if let [t0, t1] = pair
                    && (t1 - t0) * len > 1e-6
                {
                    let mid = at((t0 + t1) / 2.);
                    let eps = 0.25_f64.min((t1 - t0) * len / 4.);
                    let pos_in = union_courtyard_margin(shapes, (mid.0 + eps * nx, mid.1 + eps * ny)) > 0.;
                    let neg_in = union_courtyard_margin(shapes, (mid.0 - eps * nx, mid.1 - eps * ny)) > 0.;
                    if !(pos_in && neg_in) {
                        exposed.push(ExposedBoundary::Segment((at(*t0), at(*t1))));
                    }
                }
            }
        }
    }
    Ok(exposed)
}

fn sort_units(len: usize) -> usize {
    len.saturating_mul(usize::BITS.saturating_sub(len.leading_zeros()) as usize)
}

/// Exact signed distance from a footprint-local point to a measurable land (negative inside
/// copper, zero on the outline, positive outside).
fn signed_dist_point_to_pad(point: (f64, f64), pad: &MeasuredLand) -> f64 {
    match pad {
        MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } => {
            let (x, y) = unrotate_f64(point.0 - center.x_nm as f64, point.1 - center.y_nm as f64, *rotation);
            let iw = *width_nm as f64 / 2. - *radius_nm;
            let ih = *height_nm as f64 / 2. - *radius_nm;
            let (qx, qy) = (x.abs() - iw, y.abs() - ih);
            if qx > 0. || qy > 0. { qx.max(0.).hypot(qy.max(0.)) - *radius_nm } else { qx.max(qy) - *radius_nm }
        }
        MeasuredLand::Polygon { vertices, radius_nm } => -polygon_signed_margin(vertices, point) - *radius_nm,
        MeasuredLand::Analytic { regions, .. } => regions.signed_point_margin_nm([point.0, point.1]).ok().flatten().unwrap_or(f64::INFINITY),
    }
}

/// Minimum signed distance from an exposed circular arc `[theta0, theta1]` (at most `2*pi/96`
/// wide) to a measurable land, estimated by golden-section search.
fn signed_dist_arc_to_pad(center: (f64, f64), radius: f64, theta0: f64, theta1: f64, pad: &MeasuredLand) -> f64 {
    let eval = |theta: f64| signed_dist_point_to_pad((center.0 + radius * theta.cos(), center.1 + radius * theta.sin()), pad);
    let phi = 0.5 * (5_f64.sqrt() - 1.);
    let (mut lo, mut hi) = (theta0, theta1);
    let mut x1 = hi - phi * (hi - lo);
    let mut x2 = lo + phi * (hi - lo);
    let mut f1 = eval(x1);
    let mut f2 = eval(x2);
    for _ in 0..40 {
        if f1 < f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - phi * (hi - lo);
            f1 = eval(x1);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + phi * (hi - lo);
            f2 = eval(x2);
        }
    }
    eval(theta0).min(eval(theta1)).min(f1).min(f2).min(eval((lo + hi) / 2.))
}

/// Signed margin of a measurable land inside the union of closed courtyard regions. Single
/// rectangles, circles and closed polylines are checked directly; multi-shape unions test
/// every exposed boundary segment and circular arc of the union against the land.
fn union_pad_margin(shapes: &[ClosedRegion], exposed: &[ExposedBoundary], pad: &MeasuredLand, work: &mut Budget) -> Result<f64, CheckError> {
    let pad_units = pad.work_units();
    work.charge(20 * pad_units)?;
    match shapes {
        [ClosedRegion::Rect { center, half_w, half_h, rotation }] => {
            return Ok(ClosedRegion::rect_pad_margin(*center, *half_w, *half_h, *rotation, pad));
        }
        [ClosedRegion::Circle { center, radius }] => return Ok(ClosedRegion::circle_pad_margin(*center, *radius, pad)),
        _ => {}
    }
    let mut edge_min = f64::INFINITY;
    for boundary in exposed {
        let step_units: usize = match boundary {
            ExposedBoundary::Segment(_) => 16,
            ExposedBoundary::Arc { .. } => 48,
        };
        work.charge(step_units.saturating_mul(pad_units))?;
        let margin = match *boundary {
            ExposedBoundary::Segment((a, b)) => signed_dist_segment_to_pad(a, b, pad, work)?,
            ExposedBoundary::Arc { center, radius, theta0, theta1 } => signed_dist_arc_to_pad(center, radius, theta0, theta1, pad),
        };
        edge_min = edge_min.min(margin);
    }
    let union_units: usize = shapes.iter().map(ClosedRegion::scan_units).sum();
    let anchors = pad.anchor_points();
    work.charge(union_units.saturating_mul(anchors.len().max(17)))?;
    let mut anchor_min = f64::INFINITY;
    for pt in anchors {
        anchor_min = anchor_min.min(settled_courtyard_margin(shapes, exposed, pt, work)?);
    }
    if anchor_min > 0. && edge_min >= 0. {
        Ok(edge_min)
    } else {
        let samples = pad_boundary_points(pad);
        work.charge(union_units.saturating_mul(samples.len()))?;
        let mut sample_min = f64::INFINITY;
        for pt in samples {
            sample_min = sample_min.min(settled_courtyard_margin(shapes, exposed, pt, work)?);
        }
        // A courtyard edge may cut deeply into a pad even across a narrow gap.
        // Use its depth only as fallback evidence of a hidden interior slit.
        let exterior = curves::exterior_margin(shapes, exposed, pad, anchor_min.min(sample_min), work)?;
        Ok(if exterior < 0. { exterior } else { edge_min.min(exterior) })
    }
}

/// Intersection parameter `t` in `(0, 1)` along segment `(a, b)` where it crosses `(c, d)`, if any.
fn segment_crossing_t(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> Option<f64> {
    let (rx, ry) = (b.0 - a.0, b.1 - a.1);
    let (sx, sy) = (d.0 - c.0, d.1 - c.1);
    let denom = rx * sy - ry * sx;
    if denom.abs() <= 1e-9 {
        return None;
    }
    let (qx, qy) = (c.0 - a.0, c.1 - a.1);
    let t = (qx * sy - qy * sx) / denom;
    let u = (qx * ry - qy * rx) / denom;
    (t > 0. && t < 1. && (0. ..=1.).contains(&u)).then_some(t)
}

/// Split at crossings and at the ends of shared boundary spans, including collinear edges.
fn segment_line_cuts(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64), out: &mut Vec<f64>) {
    if let Some(t) = segment_crossing_t(a, b, c, d) {
        out.push(t);
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    if len2 == 0. {
        return;
    }
    for p in [c, d] {
        let t = ((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2;
        if t > 0. && t < 1. && (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy)) <= 1e-6 {
            out.push(t);
        }
    }
}

/// One concave component of `union_courtyard_margin` for points outside all courtyard shapes.
/// Each rectangle and circle contributes its own concave `signed_margin`, while each polygon
/// edge contributes `-point_to_segment_dist(point, edge)`.
#[derive(Clone, Copy)]
enum OutsideMarginTerm {
    Rect { center: (f64, f64), half_w: f64, half_h: f64, rotation: u16 },
    Circle { center: (f64, f64), radius: f64 },
    Edge(Edge),
}

impl OutsideMarginTerm {
    /// Evaluate this concave outside-margin term at `point`.
    fn eval(self, point: (f64, f64)) -> f64 {
        match self {
            Self::Rect { center, half_w, half_h, rotation } => {
                let (lx, ly) = unrotate_f64(point.0 - center.0, point.1 - center.1, rotation);
                (half_w - lx.abs()).min(half_h - ly.abs())
            }
            Self::Circle { center, radius } => radius - (point.0 - center.0).hypot(point.1 - center.1),
            Self::Edge((c, d)) => -point_to_segment_dist(point, c, d),
        }
    }

    // Integer upper bound on distance to an edge, certified by squared distances.
    // Coordinates <= 10^9 keep even the squared cross product within i128.
    fn distance_bound(self, p: (f64, f64)) -> Option<i128> {
        let Self::Edge((a, b)) = self else { return None };
        let integer = |v: f64| (v.abs() <= 1e9 && v.fract() == 0.).then_some(v as i128);
        let (x, y) = (integer(p.0)? - integer(a.0)?, integer(p.1)? - integer(a.1)?);
        let (dx, dy) = (integer(b.0)? - integer(a.0)?, integer(b.1)? - integer(a.1)?);
        let len = dx * dx + dy * dy;
        let dot = x * dx + y * dy;
        let (num, den) = if dot <= 0 {
            (x * x + y * y, 1)
        } else if dot >= len {
            ((x - dx).pow(2) + (y - dy).pow(2), 1)
        } else {
            ((x * dy - y * dx).pow(2), len)
        };
        let floor = (num / den).isqrt();
        Some(floor + i128::from(floor * floor * den < num))
    }
}

/// Collect the concave outside-margin components of every closed courtyard shape.
fn outside_margin_terms(shapes: &[ClosedRegion]) -> Vec<OutsideMarginTerm> {
    let mut terms = Vec::with_capacity(shapes.len());
    for shape in shapes {
        match shape {
            ClosedRegion::Rect { center, half_w, half_h, rotation } => {
                terms.push(OutsideMarginTerm::Rect { center: *center, half_w: *half_w, half_h: *half_h, rotation: *rotation });
            }
            ClosedRegion::Circle { center, radius } => {
                terms.push(OutsideMarginTerm::Circle { center: *center, radius: *radius });
            }
            ClosedRegion::Polygon(vertices) => {
                for edge in polygon_edges(vertices) {
                    terms.push(OutsideMarginTerm::Edge(edge));
                }
            }
        }
    }
    terms
}

/// One unresolved sub-interval in the concave outside-margin branch-and-bound search.
#[derive(Clone, Copy)]
struct MarginInterval {
    u: f64,
    iu: usize,
    fu: f64,
    v: f64,
    iv: usize,
    fv: f64,
    lb: f64,
    alpha: f64,
    prefer_bisect: bool,
}

/// Find the minimum of `max_k terms[k](at(t))` on an outside sub-interval `[t0, t1]` where every
/// term is concave. Splits at secant handoffs where the maximizing term changes and prunes any
/// sub-interval whose concave secant lower bound cannot beat `best`.
///
/// Charges `work` for every evaluation and split and propagates `CheckError` on budget
/// exhaustion or cancellation.
fn min_outside_margin_on_piece(
    terms: &[OutsideMarginTerm],
    at: impl Fn(f64) -> (f64, f64),
    t0: f64,
    t1: f64,
    mut best: f64,
    work: &mut Budget,
) -> Result<f64, CheckError> {
    if terms.len() <= 1 {
        return Ok(best);
    }
    let eval_max = |t: f64| -> (usize, f64) {
        let pt = at(t);
        let mut win_idx = 0;
        let mut win_val = f64::NEG_INFINITY;
        for (idx, term) in terms.iter().enumerate() {
            let val = term.eval(pt);
            if val > win_val {
                win_val = val;
                win_idx = idx;
            }
        }
        (win_idx, win_val)
    };
    let make_interval = |u: f64, iu: usize, fu: f64, v: f64, iv: usize, fv: f64, prefer_bisect: bool| -> Option<MarginInterval> {
        if iu == iv {
            return None;
        }
        let gu_v = terms[iu].eval(at(v));
        if gu_v >= fv {
            return None;
        }
        let gv_u = terms[iv].eval(at(u));
        if gv_u >= fu {
            return None;
        }
        let d0 = fu - gv_u;
        let d1 = fv - gu_v;
        let alpha = d0 / (d0 + d1);
        let lb = (fu + alpha * (gu_v - fu)).min(fv + (1. - alpha) * (gv_u - fv));
        Some(MarginInterval { u, iu, fu, v, iv, fv, lb, alpha, prefer_bisect })
    };

    // Two endpoint scans and up to two cross-evaluations for the first secant bound.
    work.charge(terms.len().saturating_mul(2).saturating_add(2))?;
    let (i0, f0) = eval_max(t0);
    let (i1, f1) = eval_max(t1);
    best = best.min(f0).min(f1);
    let Some(first) = make_interval(t0, i0, f0, t1, i1, f1, false) else {
        return Ok(best);
    };
    let mut queue = vec![first];
    let limit = RuleId::FootprintCourtyardEnclosure.limit();
    loop {
        work.charge(queue.len())?;
        let Some((pos, _)) = queue.iter().enumerate().min_by(|(_, a), (_, b)| a.lb.total_cmp(&b.lb)) else {
            break;
        };
        let item = queue.swap_remove(pos);
        // The least remaining bound must not change either the verdict or the reported nanometres.
        if !limit.broken_by(item.lb) || (limit.broken_by(best) && item.lb >= best.floor()) {
            break;
        }
        let frac = if item.prefer_bisect || !(item.alpha > 0. && item.alpha < 1.) { 0.5 } else { item.alpha };
        let mut t_split = item.u + frac * (item.v - item.u);
        if !(t_split > item.u && t_split < item.v) {
            t_split = (item.u + item.v) / 2.;
            if !(t_split > item.u && t_split < item.v) {
                // Distance to a segment is convex. Interpolate integer upper bounds
                // from the original endpoints; require coverage at depth d from the
                // left and right to meet (cross-multiply the two parameters).
                let [left, right] = [terms[item.iu], terms[item.iv]];
                let d = (-best.floor()) as i128;
                if best < 0.
                    && d <= 3_000_000_000
                    && let (Some(a), Some(b), Some(c), Some(e)) =
                        (left.distance_bound(at(0.)), left.distance_bound(at(1.)), right.distance_bound(at(0.)), right.distance_bound(at(1.)))
                    && a <= d
                    && e <= d
                    && (b <= d || c <= d || (d - a) * (c - e) >= (c - d) * (b - a))
                {
                    continue;
                }
                return Err(CheckError::TooLarge { what: "Courtyard subdivision precision (bits)".into(), limit: f64::MANTISSA_DIGITS as usize });
            }
        }
        // One full scan plus two cross-evaluations per child. Never return a partial result on exhaustion.
        work.charge(terms.len().saturating_add(4))?;
        let (im, fm) = eval_max(t_split);
        best = best.min(fm);
        let left_bisect = !item.prefer_bisect && frac > 0.95;
        if let Some(left) = make_interval(item.u, item.iu, item.fu, t_split, im, fm, left_bisect)
            && left.lb < best
        {
            queue.push(left);
        }
        let right_bisect = !item.prefer_bisect && frac < 0.05;
        if let Some(right) = make_interval(t_split, im, fm, item.v, item.iv, item.fv, right_bisect)
            && right.lb < best
        {
            queue.push(right);
        }
    }
    Ok(best)
}

/// Minimum signed courtyard margin along a finite fabrication segment `(a, b)`.
///
/// Splits the segment at every exposed courtyard boundary crossing to preserve the sign of each
/// piece, then minimizes the concave outside-margin envelope on each outside piece so handoffs
/// between shapes (or non-convex polygon edges) report the true worst protrusion. Propagates
/// `CheckError` when `work` is exhausted or cancelled.
fn segment_courtyard_margin(
    shapes: &[ClosedRegion],
    exposed: &[ExposedBoundary],
    a: (f64, f64),
    b: (f64, f64),
    work: &mut Budget,
) -> Result<f64, CheckError> {
    work.charge(2)?;
    let mut ts = vec![0., 1.];
    for boundary in exposed {
        work.charge(2)?;
        match *boundary {
            ExposedBoundary::Segment((c, d)) => segment_line_cuts(a, b, c, d, &mut ts),
            ExposedBoundary::Arc { center, radius, .. } => segment_circle_crossings(a, b, center, radius, &mut ts),
        }
    }
    work.charge(sort_units(ts.len()))?;
    ts.sort_by(f64::total_cmp);
    let at = |t: f64| (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
    let union_units = shapes.iter().map(ClosedRegion::scan_units).sum::<usize>();
    work.charge(2 * union_units)?;
    let mut worst = settled_courtyard_margin(shapes, exposed, a, work)?.min(settled_courtyard_margin(shapes, exposed, b, work)?);
    let mut terms: Option<Vec<OutsideMarginTerm>> = None;
    for pair in ts.windows(2) {
        work.charge(union_units)?;
        if let [t0, t1] = pair
            && t1 - t0 > 0.
        {
            let mid_margin = settled_courtyard_margin(shapes, exposed, at((t0 + t1) / 2.), work)?;
            worst = worst.min(mid_margin);
            if mid_margin < 0. {
                if terms.is_none() {
                    work.charge(union_units)?;
                }
                let terms = terms.get_or_insert_with(|| outside_margin_terms(shapes));
                worst = min_outside_margin_on_piece(terms, at, *t0, *t1, worst, work)?;
            }
        }
    }
    Ok(worst)
}

/// Offer a courtyard or pin-1 finding without copying its subject if it cannot be listed.
fn offer_footprint_finding(
    footprint: &FootprintCapture,
    listing: &mut Listing<'_>,
    rule: RuleId,
    value: i64,
    occurrences: &[PadOccurrenceRef],
    fabrication: Vec<FabricationRef>,
) -> Result<(), CheckError> {
    let key = SubjectKey::Footprint { footprint: &footprint.reference, source: &footprint.source };
    let bytes = Budget::finding_bytes(&footprint.reference, &footprint.source, None, "", occurrences.len() + fabrication.len());
    listing.offer(rule, key, occurrences.first(), bytes, || {
        let subject = Subject::Footprint { footprint: footprint.reference.clone(), source: footprint.source.clone() };
        Finding { fabrication, ..Finding::measured(rule, subject, value, occurrences.to_vec()) }
    })
}

/// Check courtyard presence and enclosure of all external copper lands and fabrication items.
///
/// Skips enclosure when no valid positive-area courtyard exists (emitting `footprint.courtyard.missing`
/// only when the footprint has pads), skips unresolvable lands and non-positive technical
/// rectangles, and propagates `CheckError` when `work` or output budgets are exceeded or cancelled.
fn courtyard_findings(footprint: &FootprintCapture, work: &mut Budget, listing: &mut Listing<'_>) -> Result<(), CheckError> {
    let shapes = courtyard_shapes(footprint, work)?;
    if shapes.is_empty() {
        if footprint.pads.is_empty() {
            return Ok(());
        }
        return offer_footprint_finding(footprint, listing, RuleId::FootprintCourtyardMissing, 0, &[], Vec::new());
    }
    let mut shape_edges = Vec::new();
    for shape in &shapes {
        work.charge(shape.scan_units().max(4))?;
        shape_edges.push(shape.edges());
    }
    let exposed: Vec<ExposedBoundary> = if shapes.len() > 1 {
        exposed_union_boundaries(&shapes, &shape_edges, work)?
    } else {
        match shapes.first() {
            Some(&ClosedRegion::Circle { center, radius }) => {
                vec![ExposedBoundary::Arc { center, radius, theta0: 0., theta1: std::f64::consts::TAU }]
            }
            _ => shape_edges.iter().flatten().copied().map(ExposedBoundary::Segment).collect(),
        }
    };
    let mut worst_margin: Option<f64> = None;
    let mut protruding_pads = Vec::new();
    for occurrence in &footprint.pads {
        work.checkpoint()?;
        let pad = &occurrence.pad;
        let mut occurrence_margin = f64::INFINITY;
        for raw_land in pad.external_copper_lands().into_iter().flatten() {
            let Some(land) = MeasuredLand::from_offset(pad, raw_land, work)? else {
                continue;
            };
            let margin = union_pad_margin(&shapes, &exposed, &land, work)?;
            occurrence_margin = occurrence_margin.min(margin);
        }
        if occurrence_margin < MIN_COURTYARD_ENCLOSURE_NM as f64 {
            work.charge(1)?;
            protruding_pads.push(PadOccurrenceRef { index: occurrence.index, ordinal: occurrence.ordinal });
        }
        if occurrence_margin.is_finite() {
            worst_margin = Some(worst_margin.map_or(occurrence_margin, |current| current.min(occurrence_margin)));
        }
    }
    let mut fabrication = Vec::new();
    let mut record = |item, margin: f64| {
        if RuleId::FootprintCourtyardEnclosure.limit().broken_by(margin) {
            worst_margin = Some(worst_margin.map_or(margin, |current| current.min(margin)));
            if fabrication.last() != Some(&item) {
                fabrication.push(item);
            }
        }
    };
    for (index, rect) in footprint.graphics.iter().enumerate() {
        if rect.purpose == GraphicPurpose::Fabrication && rect.width_nm > 0 && rect.height_nm > 0 {
            let [c0, c1, c2, c3] = rect_corners(rect);
            for (a, b) in [(c0, c1), (c1, c2), (c2, c3), (c3, c0)] {
                let margin = segment_courtyard_margin(&shapes, &exposed, a, b, work)?;
                record(FabricationRef::Graphic { index }, margin);
            }
        }
    }
    for (index, artwork) in footprint.artwork.iter().enumerate() {
        if artwork.purpose == GraphicPurpose::Fabrication {
            work.charge(graphic_work(&artwork.graphic.geometry))?;
            // A rejected curve is not a polyline: paths() would draw even a negative radius.
            if artwork.graphic.curve().is_some() {
                let Some(curve) = CircularPath::artwork(&artwork.graphic.geometry) else { continue };
                record(FabricationRef::Artwork { index }, curve.courtyard(&shapes, &exposed, work)?);
                continue;
            }
            let closed = matches!(artwork.graphic.geometry, Geometry::Rectangle { .. } | Geometry::Polyline { closed: true, .. });
            for path in artwork.graphic.paths() {
                if let [only] = path.as_slice() {
                    work.charge(shapes.iter().map(ClosedRegion::scan_units).sum())?;
                    let margin = settled_courtyard_margin(&shapes, &exposed, (only.x_nm as f64, only.y_nm as f64), work)?;
                    record(FabricationRef::Artwork { index }, margin);
                }
                for pair in path.windows(2) {
                    if let [a, b] = pair {
                        let margin =
                            segment_courtyard_margin(&shapes, &exposed, (a.x_nm as f64, a.y_nm as f64), (b.x_nm as f64, b.y_nm as f64), work)?;
                        record(FabricationRef::Artwork { index }, margin);
                    }
                }
                if closed
                    && path.len() >= 2
                    && let (Some(last), Some(first)) = (path.last(), path.first())
                {
                    let margin = segment_courtyard_margin(
                        &shapes,
                        &exposed,
                        (last.x_nm as f64, last.y_nm as f64),
                        (first.x_nm as f64, first.y_nm as f64),
                        work,
                    )?;
                    record(FabricationRef::Artwork { index }, margin);
                }
            }
        }
    }
    if let Some(margin) = worst_margin {
        let measured = margin.floor() as i64;
        if RuleId::FootprintCourtyardEnclosure.limit().broken_by(margin) {
            offer_footprint_finding(footprint, listing, RuleId::FootprintCourtyardEnclosure, measured, &protruding_pads, fabrication)?;
        }
    }
    Ok(())
}

/// Closest signed distance from a footprint-local line segment to a rounded-rectangle land.
fn closest_segment_to_rounded_rect(a: (f64, f64), b: (f64, f64), center: Point, width_nm: i64, height_nm: i64, rotation: u16, radius: f64) -> f64 {
    let (cx, cy) = (center.x_nm as f64, center.y_nm as f64);
    let p0 = unrotate_f64(a.0 - cx, a.1 - cy, rotation);
    let p1 = unrotate_f64(b.0 - cx, b.1 - cy, rotation);
    let (dx, dy) = (p1.0 - p0.0, p1.1 - p0.1);
    let len2 = dx * dx + dy * dy;
    let iw = width_nm as f64 / 2. - radius;
    let ih = height_nm as f64 / 2. - radius;
    let eval = |t: f64| {
        let t = t.clamp(0., 1.);
        let (x, y) = (p0.0 + t * dx, p0.1 + t * dy);
        let (qx, qy) = (x.abs() - iw, y.abs() - ih);
        if qx > 0. || qy > 0. { qx.max(0.).hypot(qy.max(0.)) - radius } else { qx.max(qy) - radius }
    };
    let mut best = eval(0.);
    let mut consider = |t: f64| {
        best = best.min(eval(t));
    };
    consider(1.);
    if len2 > 0. {
        for (sx, sy) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            consider(((sx * iw - p0.0) * dx + (sy * ih - p0.1) * dy) / len2);
            let denom = sx * dx - sy * dy;
            if denom.abs() > 0. {
                consider(((iw - ih) - (sx * p0.0 - sy * p0.1)) / denom);
            }
        }
        if dx.abs() > 0. {
            for target in [0., iw, -iw] {
                consider((target - p0.0) / dx);
            }
        }
        if dy.abs() > 0. {
            for target in [0., ih, -ih] {
                consider((target - p0.1) / dy);
            }
        }
    }
    best
}

/// Signed distance from a footprint-local line segment to a polygon land with optional round stroke.
fn signed_dist_segment_to_polygon(
    a: (f64, f64),
    b: (f64, f64),
    vertices: &[(f64, f64)],
    radius_nm: f64,
    work: &mut Budget,
) -> Result<f64, CheckError> {
    let edges = polygon_edges(vertices);
    let min_edge_dist = edges.iter().map(|&(c, d)| segment_segment_dist(a, b, c, d)).fold(f64::INFINITY, f64::min);
    let ma = polygon_signed_margin(vertices, a);
    let mb = polygon_signed_margin(vertices, b);
    if min_edge_dist > 0. && ma <= 0. && mb <= 0. {
        return Ok(min_edge_dist - radius_nm);
    }
    let mut ts = vec![0., 1.];
    for &(c, d) in &edges {
        if let Some(t) = segment_crossing_t(a, b, c, d) {
            ts.push(t);
        }
    }
    work.charge(sort_units(ts.len()))?;
    ts.sort_by(f64::total_cmp);
    let at = |t: f64| (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
    let mut best = (-ma - radius_nm).min(-mb - radius_nm);
    if min_edge_dist == 0. {
        best = best.min(-radius_nm);
    }
    for pair in ts.windows(2) {
        work.charge(vertices.len())?;
        if let [t0, t1] = pair
            && t1 - t0 > 0.
        {
            best = best.min(-polygon_signed_margin(vertices, at((t0 + t1) / 2.)) - radius_nm);
        }
    }
    Ok(best)
}

/// Signed distance from a footprint-local line segment to an analytic planar land.
fn signed_dist_segment_to_analytic(
    a: (f64, f64),
    b: (f64, f64),
    regions: &pcbcraft_geometry::planar::Regions,
    all_edges: &[LandBoundaryEdge],
    work: &mut Budget,
) -> Result<f64, CheckError> {
    let Ok(Some(gap)) = regions.segment_gap_nm([a.0, a.1], [b.0, b.1]) else {
        return Ok(f64::INFINITY);
    };
    if gap > 0. {
        return Ok(gap);
    }
    let eval_pt = |pt: (f64, f64)| regions.signed_point_margin_nm([pt.0, pt.1]).ok().flatten().unwrap_or(0.);
    let mut best = eval_pt(a).min(eval_pt(b));
    let mut ts = vec![0., 1.];
    let mut arc_ts = Vec::new();
    for &edge in all_edges {
        match edge {
            LandBoundaryEdge::Line(c, d) => segment_line_cuts(a, b, c, d, &mut ts),
            LandBoundaryEdge::Arc { center, radius, start_angle, sweep } => {
                arc_ts.clear();
                segment_circle_crossings(a, b, center, radius, &mut arc_ts);
                for &t in &arc_ts {
                    let pt = (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
                    let angle = (pt.1 - center.1).atan2(pt.0 - center.0);
                    if arc_contains_angle(start_angle, sweep, angle) {
                        ts.push(t);
                    }
                }
            }
        }
    }
    work.charge(sort_units(ts.len()))?;
    ts.sort_by(f64::total_cmp);
    let at = |t: f64| (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
    for pair in ts.windows(2) {
        work.charge(all_edges.len().max(1))?;
        if let [t0, t1] = pair
            && t1 - t0 > 0.
        {
            best = best.min(eval_pt(at((t0 + t1) / 2.)));
        }
    }
    if best < 0. {
        return Ok(best);
    }
    // The planar mm-to-nm conversion can put a shared edge a few ulps into copper.
    // Exempt only that span: the same segment can enter another part of a compound land.
    for pair in ts.windows(2) {
        let &[t0, t1] = pair else { continue };
        if t0 == t1 {
            continue;
        }
        work.charge(all_edges.len().max(1))?;
        let (p, q) = (at(t0), at(t1));
        if all_edges.iter().any(
            |edge| matches!(*edge, LandBoundaryEdge::Line(c, d) if point_to_segment_dist(p, c, d) <= 1e-6 && point_to_segment_dist(q, c, d) <= 1e-6),
        ) {
            continue;
        }
        work.charge(all_edges.len().max(1))?;
        if regions.segment_penetrates([p.0, p.1], [q.0, q.1]).unwrap_or(false) {
            return Ok(-1.);
        }
    }
    Ok(0.)
}

/// Exact signed distance from a footprint-local line segment to a measurable land (negative when
/// the segment enters copper, zero on the outline, positive outside).
fn signed_dist_segment_to_pad(a: (f64, f64), b: (f64, f64), pad: &MeasuredLand, work: &mut Budget) -> Result<f64, CheckError> {
    match pad {
        MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } => {
            Ok(closest_segment_to_rounded_rect(a, b, *center, *width_nm, *height_nm, *rotation, *radius_nm))
        }
        MeasuredLand::Polygon { vertices, radius_nm } => signed_dist_segment_to_polygon(a, b, vertices, *radius_nm, work),
        MeasuredLand::Analytic { regions, all_edges, .. } => signed_dist_segment_to_analytic(a, b, regions, all_edges, work),
    }
}

/// One silkscreen centerline segment paired with its half-stroke width in nanometres.
#[derive(Clone, Copy)]
struct SilkSegment {
    a: (f64, f64),
    b: (f64, f64),
    half_stroke_nm: f64,
}

/// Push the line segments of a polyline (with optional closing edge) paired with `half_stroke_nm`.
fn push_polyline_segments(points: &[Point], closed: bool, half_stroke_nm: f64, out: &mut Vec<SilkSegment>) {
    for pair in points.windows(2) {
        if let [a, b] = pair {
            out.push(SilkSegment { a: (a.x_nm as f64, a.y_nm as f64), b: (b.x_nm as f64, b.y_nm as f64), half_stroke_nm });
        }
    }
    if closed
        && points.len() >= 2
        && let (Some(last), Some(first)) = (points.last(), points.first())
    {
        out.push(SilkSegment { a: (last.x_nm as f64, last.y_nm as f64), b: (first.x_nm as f64, first.y_nm as f64), half_stroke_nm });
    }
}

/// Resolve only the copper exposed through the authored mounting-side mask opening.
fn exposed_mounting_land(pad: &RectPad, footprint_process: Option<Process>, work: &mut Budget) -> Result<Option<MeasuredLand>, CheckError> {
    use pcbcraft_geometry::planar::Operation;

    let Some(copper) = pad.mounting_land() else { return Ok(None) };
    match pad.pad_stack.as_ref().and_then(|stack| stack.mounting_mask.as_ref()) {
        Some(LayerFeature::Omitted) => Ok(None),
        Some(LayerFeature::Shape { land }) => {
            let units = land_build_work(&copper.geometry.shape).saturating_add(land_build_work(&land.geometry.shape));
            work.charge(units.saturating_mul(units))?;
            let placed = |feature: &OffsetLand| feature.geometry.footprint_contour(feature.center(pad.center)?);
            let (Some(metal), Some(opening)) = (placed(&copper), placed(land)) else { return Ok(None) };
            // Full containment inside a convex rectangular opening keeps native nm distances:
            // a planar mm round-trip can otherwise turn boundary contact into a 1 nm overlap.
            if matches!(copper.geometry.shape, PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Circle | PadShape::Oval)
                && land.geometry.shape == PadShape::Rectangle
            {
                work.charge(16)?;
                let fully_exposed = if metal.radius <= 0. {
                    metal.vertices().iter().all(|&corner| opening.contains_core(corner))
                } else {
                    let open_verts: Vec<(f64, f64)> = opening.vertices().iter().map(|p| (p.x_nm as f64, p.y_nm as f64)).collect();
                    metal.vertices().iter().all(|p| polygon_signed_margin(&open_verts, (p.x_nm as f64, p.y_nm as f64)) >= metal.radius)
                };
                if fully_exposed {
                    return MeasuredLand::from_offset(pad, copper, work);
                }
            }
            // Independent mask and copper offsets can leave only part of either shape exposed.
            let material = |contour: &Contour| contour.resolved_regions().cloned().or_else(|| contour.planar_region(|p| [p.x_nm, p.y_nm], 0).ok());
            let (Some(metal), Some(opening)) = (material(&metal), material(&opening)) else { return Ok(None) };
            let Ok(exposed) = metal.boolean(&opening, Operation::Intersection) else { return Ok(None) };
            MeasuredLand::from_regions(exposed, work)
        }
        None => {
            let process = pad.process.unwrap_or_default().inherit(footprint_process.unwrap_or_default());
            // Expansion exposes the whole land; erosion yields a subset or closes it entirely.
            if process.mask_margin_nm.unwrap_or(0) >= 0 {
                return MeasuredLand::from_offset(pad, copper, work);
            }
            work.charge(land_build_work(&copper.geometry.shape))?;
            if !process.valid() || !copper.valid(pad.center, None) {
                return Ok(None);
            }
            let Ok(Some(Some(opening))) = process.derived_aperture(pad, true, false) else { return Ok(None) };
            MeasuredLand::from_offset(pad, opening, work)
        }
    }
}

/// Silkscreen-over-pad findings for one footprint.
fn silkscreen_findings(footprint: &FootprintCapture, work: &mut Budget, listing: &mut Listing<'_>) -> Result<(), CheckError> {
    let default_half = DEFAULT_SILK_STROKE_NM as f64 / 2.;
    let mut segments: Vec<SilkSegment> = Vec::new();
    let mut arcs = Vec::new();
    let mut filled_regions = Vec::new();
    for path in &footprint.silkscreen {
        work.charge(path.points.len())?;
        push_polyline_segments(&path.points, path.closed, default_half, &mut segments);
    }
    for rect in &footprint.graphics {
        work.charge(4)?;
        if rect.purpose == GraphicPurpose::Silkscreen && rect.width_nm > 0 && rect.height_nm > 0 {
            let [c0, c1, c2, c3] = rect_corners(rect);
            segments.extend([
                SilkSegment { a: c0, b: c1, half_stroke_nm: default_half },
                SilkSegment { a: c1, b: c2, half_stroke_nm: default_half },
                SilkSegment { a: c2, b: c3, half_stroke_nm: default_half },
                SilkSegment { a: c3, b: c0, half_stroke_nm: default_half },
            ]);
        }
    }
    for artwork in &footprint.artwork {
        if artwork.purpose == GraphicPurpose::Silkscreen {
            work.charge(graphic_work(&artwork.graphic.geometry))?;
            let half = artwork.graphic.stroke_nm.max(0) as f64 / 2.;
            let closed = matches!(artwork.graphic.geometry, Geometry::Rectangle { .. } | Geometry::Polyline { closed: true, .. });
            if artwork.graphic.curve().is_some() {
                let Some(curve) = CircularPath::artwork(&artwork.graphic.geometry) else { continue };
                arcs.push((curve, half));
            } else {
                for path in artwork.graphic.paths() {
                    push_polyline_segments(&path, closed, half, &mut segments);
                }
            }
            if artwork.graphic.fill != Fill::None
                && let Some(region) = ClosedRegion::from_geometry(&artwork.graphic.geometry)
            {
                work.charge(region.scan_units().saturating_mul(4))?;
                let sample = region.sample_point();
                filled_regions.push((region, sample));
            }
        }
    }
    if segments.is_empty() && arcs.is_empty() && filled_regions.is_empty() {
        return Ok(());
    }
    for occurrence in &footprint.pads {
        work.checkpoint()?;
        let Some(land) = exposed_mounting_land(&occurrence.pad, footprint.process, work)? else { continue };
        let pad_units = land.work_units();
        let mut worst: Option<f64> = None;
        for &(curve, half) in &arcs {
            let clearance = curve.silk(&land, half, work)? - half;
            worst = Some(worst.map_or(clearance, |current| current.min(clearance)));
        }
        for segment in &segments {
            work.charge(16usize.saturating_mul(pad_units))?;
            let clearance = signed_dist_segment_to_pad(segment.a, segment.b, &land, work)? - segment.half_stroke_nm;
            worst = Some(worst.map_or(clearance, |current| current.min(clearance)));
        }
        if !filled_regions.is_empty() {
            let anchors = land.anchor_points();
            // A coincident fill can cover a frame with its own sample inside the void.
            let points = boundary_samples(&land, true);
            let sample_count = anchors.len().saturating_add(points.len()).max(17);
            for (region, sample) in &filled_regions {
                work.charge(region.scan_units().saturating_mul(sample_count).saturating_add(pad_units))?;
                let inside_margin =
                    anchors.iter().copied().chain(points.iter().copied()).map(|pt| region.signed_margin(pt)).fold(f64::NEG_INFINITY, f64::max);
                // Ignore sub-micro-nanometre drift on coincident planar boundary samples.
                if inside_margin > 1e-6 {
                    let clearance = -inside_margin;
                    worst = Some(worst.map_or(clearance, |current| current.min(clearance)));
                }
                if let Some(sample) = *sample {
                    let dist = signed_dist_point_to_pad(sample, &land);
                    if dist < 0. {
                        worst = Some(worst.map_or(dist, |current| current.min(dist)));
                    }
                }
            }
        }
        let rule = RuleId::PadSilkscreenOverlap;
        if let Some(clearance) = worst.filter(|&clearance| rule.limit().broken_by(clearance)) {
            let key = SubjectKey::Pad { footprint: &footprint.reference, number: &occurrence.number, source: &footprint.source };
            let occ_ref = PadOccurrenceRef { index: occurrence.index, ordinal: occurrence.ordinal };
            let bytes = Budget::finding_bytes(&footprint.reference, &footprint.source, None, &occurrence.number, 1);
            listing.offer(rule, key, Some(&occ_ref), bytes, || {
                let subject =
                    Subject::Pad { footprint: footprint.reference.clone(), number: occurrence.number.clone(), source: footprint.source.clone() };
                Finding::measured(rule, subject, clearance.floor() as i64, vec![occ_ref])
            })?;
        }
    }
    Ok(())
}

/// Axis-aligned bounding box of a set of footprint-local points.
fn point_bounds(points: impl Iterator<Item = (f64, f64)>) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for (x, y) in points {
        bounds = Some(match bounds {
            Some((min_x, max_x, min_y, max_y)) => (min_x.min(x), max_x.max(x), min_y.min(y), max_y.max(y)),
            None => (x, x, y, y),
        });
    }
    bounds
}

type MarkBounds = (f64, f64, f64, f64);

#[derive(Clone, Copy)]
struct DiagonalStroke {
    line: (i128, i128, i128),
    left: Point,
    right: Point,
}

// Use an exact primitive direction and line intercept before losing the slope in a box.
fn diagonal_stroke(points: &[Point]) -> Option<DiagonalStroke> {
    let left = *points.iter().min_by_key(|p| p.x_nm)?;
    let right = *points.iter().max_by_key(|p| p.x_nm)?;
    let dx = i128::from(right.x_nm) - i128::from(left.x_nm);
    let dy = i128::from(right.y_nm) - i128::from(left.y_nm);
    if dx == 0 || dy == 0 {
        return None;
    }
    let (mut gcd, mut rem) = (dx, dy.abs());
    while rem != 0 {
        (gcd, rem) = (rem, gcd % rem);
    }
    let (x, y) = (dx / gcd, dy / gcd);
    // Transported points may span the full i64 range. An off-line point's intercept
    // can exceed i128; fall back to the original path bounds instead of merging it.
    let intercept = |p: &Point| x.checked_mul(i128::from(p.y_nm))?.checked_sub(y.checked_mul(i128::from(p.x_nm))?);
    let c = intercept(&left)?;
    points.iter().all(|p| intercept(p) == Some(c)).then_some(DiagonalStroke { line: (x, y, c), left, right })
}

fn merge_diagonal_strokes(
    mut strokes: Vec<(GraphicPurpose, i64, DiagonalStroke)>,
    bounds: &mut Vec<MarkBounds>,
    work: &mut Budget,
) -> Result<(), CheckError> {
    work.charge(sort_units(strokes.len()))?;
    strokes.sort_unstable_by_key(|(purpose, width, s)| (*purpose == GraphicPurpose::Fabrication, *width, s.line, s.left.x_nm));
    let mut iter = strokes.into_iter().peekable();
    while let Some((purpose, width, mut s)) = iter.next() {
        work.charge(1)?;
        while let Some((_, _, next)) = iter.next_if(|(p, w, t)| *p == purpose && *w == width && t.line == s.line && t.left.x_nm <= s.right.x_nm) {
            work.charge(1)?;
            if next.right.x_nm > s.right.x_nm {
                s.right = next.right;
            }
        }
        bounds.push((s.left.x_nm as f64, s.right.x_nm as f64, s.left.y_nm.min(s.right.y_nm) as f64, s.left.y_nm.max(s.right.y_nm) as f64));
    }
    Ok(())
}

/// Deduplicate candidate mark bounding boxes and merge contiguous axis-aligned centerlines so
/// duplicate or segmented ticks count as one orientation mark. Propagates `CheckError` when
/// sorting or merging exhausts `work` or detects cancellation.
fn normalize_mark_bounds(mut bounds: Vec<MarkBounds>, work: &mut Budget) -> Result<Vec<MarkBounds>, CheckError> {
    let compare = |a: &MarkBounds, b: &MarkBounds| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.total_cmp(&b.2)).then(a.3.total_cmp(&b.3));
    for horizontal in [false, true] {
        work.charge(sort_units(bounds.len()))?;
        // Put all intervals for a fixed X together; transpose for horizontal intervals.
        if horizontal {
            for b in &mut bounds {
                *b = (b.2, b.3, b.0, b.1);
            }
        }
        bounds.sort_unstable_by(compare);
        let mut merged: Vec<MarkBounds> = Vec::with_capacity(bounds.len());
        for b in bounds {
            work.charge(1)?;
            if let Some(last) = merged.last_mut() {
                if *last == b {
                    continue;
                }
                if last.0 == last.1 && (last.0, last.1) == (b.0, b.1) && b.2 <= last.3 {
                    last.3 = last.3.max(b.3);
                    continue;
                }
            }
            merged.push(b);
        }
        bounds = merged;
    }
    for b in &mut bounds {
        *b = (b.2, b.3, b.0, b.1);
    }
    Ok(bounds)
}

/// Minimum distance beyond a pad's mounting-land half-diagonal within which a silkscreen or
/// fabrication mark can vote as a local pin-1 orientation indicator (1.5 mm).
const PIN1_MARK_MIN_LOCALITY_NM: f64 = 1_500_000.;

/// Canonical visible shape of a mounting land used to decide whether pin 1 has a distinct land
/// shape. Visually identical encodings (such as a fully rounded square, a square oval, and a
/// circle, or a zero-radius rounded rectangle and a rectangle) normalize to the same variant.
#[derive(Debug, PartialEq, Eq)]
enum NormalizedLandStyle {
    Circle,
    Rectangle,
    RoundedRectangle { corner_radius_nm: i64 },
    Oval,
    Polygon { points: Arc<[Point]>, stroke_nm: i64 },
    Compound { geometry: Arc<crate::board::compound_pad::CompoundPad>, offset_nm: i64, paste_anchor_height_nm: Option<i64> },
    ChamferedRectangle { rounding_ppm: u32, chamfer_ppm: u32, chamfered: [bool; 4], offset_nm: i64 },
    Trapezoid { delta_nm: [i64; 2], offset_nm: i64 },
}

/// Normalize a mounting land's authored shape to its visible contour category for pin-1 checks.
fn normalized_land_style(geometry: &LandGeometry) -> NormalizedLandStyle {
    let square = geometry.width_nm == geometry.height_nm;
    let short = geometry.width_nm.min(geometry.height_nm);
    match &geometry.shape {
        PadShape::Circle => NormalizedLandStyle::Circle,
        PadShape::Rectangle => NormalizedLandStyle::Rectangle,
        PadShape::Oval => {
            if square {
                NormalizedLandStyle::Circle
            } else {
                NormalizedLandStyle::Oval
            }
        }
        PadShape::RoundedRectangle => {
            if geometry.corner_radius_nm <= 0 {
                NormalizedLandStyle::Rectangle
            } else if short > 0 && geometry.corner_radius_nm >= short / 2 {
                if square { NormalizedLandStyle::Circle } else { NormalizedLandStyle::Oval }
            } else {
                NormalizedLandStyle::RoundedRectangle { corner_radius_nm: geometry.corner_radius_nm }
            }
        }
        PadShape::Polygon { points, stroke_nm } => NormalizedLandStyle::Polygon { points: points.clone(), stroke_nm: *stroke_nm },
        PadShape::Compound { geometry: compound, offset_nm, paste_anchor_height_nm } => {
            NormalizedLandStyle::Compound { geometry: compound.clone(), offset_nm: *offset_nm, paste_anchor_height_nm: *paste_anchor_height_nm }
        }
        PadShape::ChamferedRectangle { rounding_ppm, chamfer_ppm, chamfered, offset_nm } => {
            if *offset_nm == 0 && (!chamfered.iter().any(|&c| c) || *chamfer_ppm == 0) {
                let any_round = chamfered.iter().any(|&c| !c) && *rounding_ppm > 0;
                if !any_round {
                    return NormalizedLandStyle::Rectangle;
                }
                if !chamfered.iter().any(|&c| c) && *rounding_ppm >= 500_000 {
                    return if square { NormalizedLandStyle::Circle } else { NormalizedLandStyle::Oval };
                }
            }
            NormalizedLandStyle::ChamferedRectangle {
                rounding_ppm: *rounding_ppm,
                chamfer_ppm: *chamfer_ppm,
                chamfered: *chamfered,
                offset_nm: *offset_nm,
            }
        }
        PadShape::Trapezoid { delta_nm, offset_nm } => {
            if *delta_nm == [0, 0] && *offset_nm == 0 {
                NormalizedLandStyle::Rectangle
            } else {
                NormalizedLandStyle::Trapezoid { delta_nm: *delta_nm, offset_nm: *offset_nm }
            }
        }
    }
}

/// Pin-1 marker finding for a multi-pad footprint (3 or more pads with a unique pin `"1"` or `"A1"`).
fn pin1_findings(footprint: &FootprintCapture, work: &mut Budget, listing: &mut Listing<'_>) -> Result<(), CheckError> {
    if footprint.pads.len() < 3 {
        return Ok(());
    }
    work.charge(footprint.pads.len().saturating_mul(6))?;
    let find_unique = |target: &str| {
        let mut matches = footprint.pads.iter().enumerate().filter(|(_, pad)| pad.number == target);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    };
    let Some((pin1_pos, pin1)) = find_unique("1").or_else(|| find_unique("A1")) else {
        return Ok(());
    };
    let style = |pad: &RectPad| pad.mounting_land().map(|land| normalized_land_style(&land.geometry));
    let distinct_land = style(&pin1.pad).is_some_and(|pin1_style| {
        footprint.pads.iter().enumerate().all(|(pos, pad)| pos == pin1_pos || style(&pad.pad).is_some_and(|other| other != pin1_style))
    });
    if distinct_land {
        return Ok(());
    }
    let count = footprint.pads.len() as f64;
    let centroid = (
        footprint.pads.iter().map(|p| p.pad.center.x_nm as f64).sum::<f64>() / count,
        footprint.pads.iter().map(|p| p.pad.center.y_nm as f64).sum::<f64>() / count,
    );
    let mut candidate_bounds = Vec::new();
    let mut strokes = Vec::new();
    for path in &footprint.silkscreen {
        work.charge(path.points.len())?;
        if let Some(stroke) = diagonal_stroke(&path.points) {
            strokes.push((GraphicPurpose::Silkscreen, DEFAULT_SILK_STROKE_NM, stroke));
        } else if let Some(bounds) = point_bounds(path.points.iter().map(|p| (p.x_nm as f64, p.y_nm as f64))) {
            candidate_bounds.push(bounds);
        }
    }
    for rect in &footprint.graphics {
        work.charge(4)?;
        if matches!(rect.purpose, GraphicPurpose::Silkscreen | GraphicPurpose::Fabrication)
            && rect.width_nm > 0
            && rect.height_nm > 0
            && let Some(bounds) = point_bounds(rect_corners(rect).into_iter())
        {
            candidate_bounds.push(bounds);
        }
    }
    for artwork in &footprint.artwork {
        if matches!(artwork.purpose, GraphicPurpose::Silkscreen | GraphicPurpose::Fabrication) {
            work.charge(graphic_work(&artwork.graphic.geometry))?;
            if artwork.graphic.curve().is_some_and(|curve| curve.radius_nm <= 0) {
                continue;
            }
            let paths = artwork.graphic.paths();
            if matches!(artwork.graphic.geometry, Geometry::Line { .. } | Geometry::Polyline { .. })
                && let [path] = paths.as_slice()
                && let Some(stroke) = diagonal_stroke(path)
            {
                strokes.push((artwork.purpose, artwork.graphic.stroke_nm, stroke));
            } else if let Some(bounds) = point_bounds(paths.iter().flatten().map(|p| (p.x_nm as f64, p.y_nm as f64))) {
                candidate_bounds.push(bounds);
            }
        }
    }
    merge_diagonal_strokes(strokes, &mut candidate_bounds, work)?;
    // Authored duplicate marks (including a reversed stroke) are not extra evidence. Merge
    // contiguous axis-aligned centerlines so splitting a simple tick does not change the vote.
    let candidate_bounds = normalize_mark_bounds(candidate_bounds, work)?;
    let mut local_marks = vec![0_usize; footprint.pads.len()];
    let mut pad_locality = vec![None::<f64>; footprint.pads.len()];
    for (min_x, max_x, min_y, max_y) in candidate_bounds {
        if min_x <= centroid.0 && centroid.0 <= max_x && min_y <= centroid.1 && centroid.1 <= max_y {
            continue;
        }
        work.charge(footprint.pads.len())?;
        let mid = ((min_x + max_x) / 2., (min_y + max_y) / 2.);
        let mut nearest: Option<(usize, f64)> = None;
        let mut second_dist = f64::INFINITY;
        for (pos, pad) in footprint.pads.iter().enumerate() {
            let dist = (mid.0 - pad.pad.center.x_nm as f64).hypot(mid.1 - pad.pad.center.y_nm as f64);
            match nearest {
                None => nearest = Some((pos, dist)),
                Some((_, best)) if dist < best => {
                    second_dist = best;
                    nearest = Some((pos, dist));
                }
                Some(_) if dist < second_dist => second_dist = dist,
                Some(_) => {}
            }
        }
        if let Some((pos, best)) = nearest
            && second_dist - best > 1.
        {
            let max_dist = match pad_locality.get(pos).copied().flatten() {
                Some(limit) => limit,
                None => {
                    work.charge(footprint.pads.len())?;
                    let target = &footprint.pads[pos].pad;
                    let (w, h) = match target.mounting_land() {
                        Some(land) => (land.geometry.width_nm, land.geometry.height_nm),
                        None => (target.width_nm, target.height_nm),
                    };
                    let half_diag = (w as f64 / 2.).hypot(h as f64 / 2.);
                    let pitch = footprint
                        .pads
                        .iter()
                        .enumerate()
                        .filter(|&(other_pos, _)| other_pos != pos)
                        .map(|(_, other)| {
                            let dx = other.pad.center.x_nm as f64 - target.center.x_nm as f64;
                            let dy = other.pad.center.y_nm as f64 - target.center.y_nm as f64;
                            dx.hypot(dy)
                        })
                        .fold(f64::INFINITY, f64::min);
                    let limit = half_diag + PIN1_MARK_MIN_LOCALITY_NM.max(if pitch.is_finite() { pitch } else { 0. });
                    if let Some(slot) = pad_locality.get_mut(pos) {
                        *slot = Some(limit);
                    }
                    limit
                }
            };
            if best <= max_dist
                && let Some(slot) = local_marks.get_mut(pos)
            {
                *slot += 1;
            }
        }
    }
    let pin1_marks = local_marks.get(pin1_pos).copied().unwrap_or(0);
    let max_other = local_marks.iter().enumerate().filter(|&(pos, _)| pos != pin1_pos).map(|(_, &c)| c).max().unwrap_or(0);
    if pin1_marks == 0 || pin1_marks <= max_other {
        offer_footprint_finding(
            footprint,
            listing,
            RuleId::FootprintPin1Missing,
            0,
            &[PadOccurrenceRef { index: pin1.index, ordinal: pin1.ordinal }],
            Vec::new(),
        )?;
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
