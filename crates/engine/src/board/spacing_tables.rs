//! Versioned, user-supplied insulation spacing table data and validation.
//!
//! PCBCraft does not bundle IEC 60664-1 or other paid standard table values. Consumers that
//! require standard spacing tables load a user-supplied table set (from a file or project
//! setting) through this module and report [`TableLoadErrorKind::NotSupplied`] when none is
//! configured. Every loaded table set is validated row-by-row, canonicalized into deterministic
//! order, and tagged with a SHA-256 checksum over its canonical JSON representation so any edit
//! to table metadata or row values changes the digest and invalidates earlier derivations.

use crate::board::materials::{MaterialGroup, Source};
use serde::{Deserialize, Serialize};
use std::fmt;

#[cfg(test)]
mod tests;
mod validation;

/// Schema header for versioned user-supplied spacing table files.
pub const FORMAT: &str = "pcbcraft-spacing-table/1";
/// Maximum serialized spacing table payload size, checked before parsing or writing.
pub const MAX_TABLE_BYTES: usize = 1_048_576;
/// Maximum number of rows permitted in any single spacing table family.
pub const MAX_ROWS_PER_TABLE: usize = 512;
/// Maximum representable voltage in whole volts, aligned with material insulation reports.
pub const MAX_VOLTAGE_V: u32 = 10_000_000;
/// Maximum representable clearance or creepage distance in whole nanometres (1,000 mm).
pub const MAX_DISTANCE_NM: i64 = 1_000_000_000;
/// Maximum representable altitude in whole metres (100 km).
pub const MAX_ALTITUDE_M: u32 = 100_000;
/// Minimum altitude multiplication factor in parts per million (1.000000x).
pub const MIN_ALTITUDE_FACTOR_PPM: u32 = 1_000_000;
/// Maximum altitude multiplication factor in parts per million (100.000000x).
pub const MAX_ALTITUDE_FACTOR_PPM: u32 = 100_000_000;
/// Maximum representable frequency bound in whole hertz, aligned with dielectric reports.
pub const MAX_FREQUENCY_HZ: u64 = 1_000_000_000_000_000;

/// Identifies one of the six spacing table families carried by a [`SpacingTableSet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableKind {
    /// Rated impulse withstand voltage by line-to-neutral RMS voltage band and overvoltage category.
    RatedImpulse,
    /// Minimum air clearance by rated impulse voltage, field condition, and pollution degree.
    ImpulseClearance,
    /// Rationalised supply voltages for mains and DC distribution systems.
    RationalisedVoltages,
    /// Minimum creepage distance by RMS working voltage, pollution degree, surface, and material group.
    Creepage,
    /// Minimum air clearance for steady-state or recurring peak working voltage.
    SteadyStateClearance,
    /// Altitude multiplication factors for clearances above the table's reference altitude.
    AltitudeFactors,
}

impl TableKind {
    /// All six table families in canonical field order.
    pub const ALL: [Self; 6] =
        [Self::RatedImpulse, Self::ImpulseClearance, Self::RationalisedVoltages, Self::Creepage, Self::SteadyStateClearance, Self::AltitudeFactors];

    /// Stable JSON field name for this table family.
    pub const fn name(self) -> &'static str {
        match self {
            Self::RatedImpulse => "rated_impulse",
            Self::ImpulseClearance => "impulse_clearance",
            Self::RationalisedVoltages => "rationalised_voltages",
            Self::Creepage => "creepage",
            Self::SteadyStateClearance => "steady_state_clearance",
            Self::AltitudeFactors => "altitude_factors",
        }
    }
}

impl fmt::Display for TableKind {
    /// Format the table family using its canonical schema field name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Overvoltage category controlling rated impulse selection in user-supplied tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum OvervoltageCategory {
    #[serde(rename = "I")]
    One,
    #[serde(rename = "II")]
    Two,
    #[serde(rename = "III")]
    Three,
    #[serde(rename = "IV")]
    Four,
}

impl OvervoltageCategory {
    /// Canonical string representation stored in spacing table files.
    pub const fn name(self) -> &'static str {
        match self {
            Self::One => "I",
            Self::Two => "II",
            Self::Three => "III",
            Self::Four => "IV",
        }
    }
}

/// Micro-environment pollution degree used by clearance and creepage tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PollutionDegree {
    #[serde(rename = "PD1")]
    One,
    #[serde(rename = "PD2")]
    Two,
    #[serde(rename = "PD3")]
    Three,
    #[serde(rename = "PD4")]
    Four,
}

impl PollutionDegree {
    /// Canonical string representation stored in spacing table files.
    pub const fn name(self) -> &'static str {
        match self {
            Self::One => "PD1",
            Self::Two => "PD2",
            Self::Three => "PD3",
            Self::Four => "PD4",
        }
    }
}

/// Electric field uniformity condition for air clearance rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldCondition {
    /// Conservative non-uniform field (commonly designated Case A in insulation standards).
    Inhomogeneous,
    /// Uniform field requiring verification by test (commonly designated Case B).
    Homogeneous,
}

impl FieldCondition {
    /// Canonical string representation stored in spacing table files.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inhomogeneous => "inhomogeneous",
            Self::Homogeneous => "homogeneous",
        }
    }
}

/// Insulating surface category for creepage and optional surface-specific clearance rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    /// Printed wiring board insulating surface.
    PrintedWiring,
    /// Other insulating surfaces whose tracking behavior depends on material group.
    Other,
}

impl SurfaceKind {
    /// Canonical string representation stored in spacing table files.
    pub const fn name(self) -> &'static str {
        match self {
            Self::PrintedWiring => "printed_wiring",
            Self::Other => "other",
        }
    }
}

/// Supply distribution topology for rationalised voltage rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupplySystem {
    /// Single-phase two-wire supply.
    SinglePhaseTwoWire,
    /// Single-phase three-wire (split-phase) supply.
    SinglePhaseThreeWire,
    /// Three-phase three-wire supply (without neutral).
    ThreePhaseThreeWire,
    /// Three-phase four-wire supply (with neutral).
    ThreePhaseFourWire,
    /// Direct-current supply.
    Dc,
}

impl SupplySystem {
    /// Canonical string representation stored in spacing table files.
    pub const fn name(self) -> &'static str {
        match self {
            Self::SinglePhaseTwoWire => "single_phase_two_wire",
            Self::SinglePhaseThreeWire => "single_phase_three_wire",
            Self::ThreePhaseThreeWire => "three_phase_three_wire",
            Self::ThreePhaseFourWire => "three_phase_four_wire",
            Self::Dc => "dc",
        }
    }
}

/// Per-row source citation retained offline so derivations and errors name the exact row.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowProvenance {
    /// Clause, table or section reference in the user's source document (1..=80 characters).
    pub clause: String,
    /// Stable row identifier within its table (1..=80 characters, unique per table).
    pub row_ref: String,
    /// Optional human note or verification record reference (1..=200 characters).
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Identity, version and provenance metadata for a user-supplied spacing table set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableMetadata {
    /// User-chosen stable identifier for this table set (1..=80 characters).
    pub id: String,
    /// Name of the standard or policy described by the user's table (1..=80 characters).
    pub standard: String,
    /// Edition or release label of the user's table (1..=80 characters).
    pub edition: String,
    /// Positive content revision of this table set; bump when any value changes.
    pub table_version: u32,
    /// Explicitly marks invented/synthetic tables used for tests or examples; omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synthetic: bool,
    /// Optional upper frequency limit covered by this table set, in whole hertz.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_frequency_hz: Option<u64>,
    /// Optional reference altitude in whole metres up to which base clearances apply unscaled.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub reference_altitude_m: Option<u32>,
    /// Offline provenance of the user-supplied table data.
    #[serde(deserialize_with = "validation::object")]
    pub source: Source,
}

/// One rated impulse withstand voltage entry keyed by voltage band and overvoltage category.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RatedImpulseRow {
    /// Inclusive upper bound of the line-to-neutral RMS supply voltage band, in whole volts.
    pub max_line_to_neutral_rms_v: u32,
    /// Overvoltage category to which this rated impulse applies.
    #[serde(deserialize_with = "string_enum")]
    pub overvoltage_category: OvervoltageCategory,
    /// Rated impulse withstand voltage, in whole volts.
    pub rated_impulse_v: u32,
    /// Clause and row provenance in the user's source document.
    #[serde(deserialize_with = "validation::object")]
    pub provenance: RowProvenance,
}

/// One impulse air clearance entry keyed by impulse voltage, field condition, pollution degree,
/// and optional surface qualification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpulseClearanceRow {
    /// Rated impulse withstand voltage, in whole volts.
    pub rated_impulse_v: u32,
    /// Electric field uniformity condition (inhomogeneous or homogeneous).
    #[serde(deserialize_with = "string_enum")]
    pub field_condition: FieldCondition,
    /// Micro-environment pollution degree.
    #[serde(deserialize_with = "string_enum")]
    pub pollution_degree: PollutionDegree,
    /// Optional surface qualification when a table defines surface-specific clearance rows.
    #[serde(default, deserialize_with = "present_string_enum", skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceKind>,
    /// Minimum required clearance in whole nanometres (1 mm = 1,000,000 nm).
    pub clearance_nm: i64,
    /// Clause and row provenance in the user's source document.
    #[serde(deserialize_with = "validation::object")]
    pub provenance: RowProvenance,
}

/// One rationalised supply voltage entry mapping a nominal system to rationalised RMS voltages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RationalisedVoltageRow {
    /// Distribution topology of the supply system.
    #[serde(deserialize_with = "string_enum")]
    pub system: SupplySystem,
    /// Nominal line-to-line (or single-phase/DC) RMS voltage, in whole volts.
    pub nominal_rms_v: u32,
    /// Optional nominal line-to-neutral RMS voltage for multi-wire systems, in whole volts.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub nominal_line_to_neutral_v: Option<u32>,
    /// Rationalised RMS voltage between supply lines, in whole volts.
    pub rationalised_line_to_line_v: u32,
    /// Optional rationalised RMS voltage between line and earth, in whole volts.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub rationalised_line_to_earth_v: Option<u32>,
    /// Clause and row provenance in the user's source document.
    #[serde(deserialize_with = "validation::object")]
    pub provenance: RowProvenance,
}

/// One creepage distance entry keyed by RMS working voltage, pollution degree, surface kind,
/// and material group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreepageRow {
    /// Long-term RMS working voltage, in whole volts.
    pub rms_v: u32,
    /// Micro-environment pollution degree.
    #[serde(deserialize_with = "string_enum")]
    pub pollution_degree: PollutionDegree,
    /// Insulating surface category.
    #[serde(deserialize_with = "string_enum")]
    pub surface: SurfaceKind,
    /// Insulating material group; required for [`SurfaceKind::Other`] and optional for
    /// [`SurfaceKind::PrintedWiring`] when the table is material-group-independent.
    #[serde(default, deserialize_with = "present_string_enum", skip_serializing_if = "Option::is_none")]
    pub material_group: Option<MaterialGroup>,
    /// Minimum required creepage distance in whole nanometres (1 mm = 1,000,000 nm).
    pub creepage_nm: i64,
    /// Clause and row provenance in the user's source document.
    #[serde(deserialize_with = "validation::object")]
    pub provenance: RowProvenance,
}

/// One steady-state or recurring-peak air clearance entry keyed by peak voltage and field condition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteadyStateClearanceRow {
    /// Steady-state or recurring-peak voltage, in whole volts.
    pub peak_v: u32,
    /// Electric field uniformity condition (inhomogeneous or homogeneous).
    #[serde(deserialize_with = "string_enum")]
    pub field_condition: FieldCondition,
    /// Minimum required clearance in whole nanometres (1 mm = 1,000,000 nm).
    pub clearance_nm: i64,
    /// Clause and row provenance in the user's source document.
    #[serde(deserialize_with = "validation::object")]
    pub provenance: RowProvenance,
}

/// One altitude multiplication factor entry for clearances above the table's reference altitude.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AltitudeFactorRow {
    /// Operating altitude in whole metres.
    pub altitude_m: u32,
    /// Clearance multiplication factor in parts per million (`1_000_000` = 1.000000x).
    pub factor_ppm: u32,
    /// Clause and row provenance in the user's source document.
    #[serde(deserialize_with = "validation::object")]
    pub provenance: RowProvenance,
}

/// Versioned, pluggable container for user-supplied insulation spacing tables.
///
/// Individual table vectors may be empty when a user supplies only the tables needed for their
/// workflow, but at least one table family must contain rows for the set to load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpacingTableSet {
    /// Schema format header, currently [`FORMAT`].
    pub format: String,
    /// Standard identity, edition, version, applicability bounds and provenance.
    pub metadata: TableMetadata,
    /// Rated impulse withstand voltage rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rated_impulse: Vec<RatedImpulseRow>,
    /// Impulse air clearance rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impulse_clearance: Vec<ImpulseClearanceRow>,
    /// Rationalised supply voltage rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rationalised_voltages: Vec<RationalisedVoltageRow>,
    /// Creepage distance rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub creepage: Vec<CreepageRow>,
    /// Steady-state and recurring-peak clearance rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steady_state_clearance: Vec<SteadyStateClearanceRow>,
    /// Altitude correction factor rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub altitude_factors: Vec<AltitudeFactorRow>,
}

/// Structured category for every spacing table loading or availability failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TableLoadErrorKind {
    /// No user-supplied table file or project table setting was provided.
    NotSupplied,
    /// Input or encoded output exceeds [`MAX_TABLE_BYTES`].
    SizeLimitExceeded,
    /// Malformed UTF-8 or JSON, or a decoding error in the envelope or metadata.
    Syntax,
    /// The `format` header is not [`FORMAT`].
    UnsupportedFormat,
    /// Table-set metadata failed range, text or provenance validation.
    InvalidMetadata,
    /// None of the six table families contains any rows.
    EmptyTableSet,
    /// A specific required table family is absent from the supplied table set.
    TableNotSupplied,
    /// A table contains more than [`MAX_ROWS_PER_TABLE`] rows.
    RowLimitExceeded,
    /// A row failed decoding (including wrong types, duplicate or unknown fields)
    /// or failed bounds, provenance, uniqueness or monotonicity checks.
    CorruptedRow,
}

/// Typed diagnostic returned whenever loading or validating a spacing table set fails.
///
/// When a specific row fails decoding or validation, `table`, `row_index` (zero-based in the
/// caller's input order before canonical sorting) and, when available, `row_ref` identify it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableLoadError {
    pub kind: TableLoadErrorKind,
    pub table: Option<TableKind>,
    pub row_index: Option<usize>,
    pub row_ref: Option<String>,
    pub message: String,
}

impl TableLoadError {
    /// Construct the standard diagnostic when no user-supplied spacing table has been provided.
    pub fn not_supplied() -> Self {
        Self::top(
            TableLoadErrorKind::NotSupplied,
            "no user-supplied spacing table was provided; configure a spacing table file or project setting (no standard table values are bundled)",
        )
    }

    /// Construct a size-limit error when an input payload or file exceeds [`MAX_TABLE_BYTES`].
    pub fn size_limit_exceeded(bytes: u64) -> Self {
        Self::top(
            TableLoadErrorKind::SizeLimitExceeded,
            format!("spacing table payload is {bytes} bytes, exceeding the {MAX_TABLE_BYTES}-byte limit"),
        )
    }

    /// Construct a top-level load error that does not belong to a single table or row.
    pub(crate) fn top(kind: TableLoadErrorKind, message: impl Into<String>) -> Self {
        Self { kind, table: None, row_index: None, row_ref: None, message: message.into() }
    }

    /// Construct a table-level error that applies to one table family as a whole.
    pub(crate) fn table_err(kind: TableLoadErrorKind, table: TableKind, message: impl Into<String>) -> Self {
        Self { kind, table: Some(table), row_index: None, row_ref: None, message: message.into() }
    }

    /// Construct a row-level error naming the table, zero-based input row index, and optional `row_ref`.
    pub(crate) fn row_err(kind: TableLoadErrorKind, table: TableKind, row_index: usize, row_ref: Option<String>, message: impl Into<String>) -> Self {
        Self { kind, table: Some(table), row_index: Some(row_index), row_ref, message: message.into() }
    }
}

impl fmt::Display for TableLoadError {
    /// Render table and row location before the reason so callers and logs pinpoint corrupted rows.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.table, self.row_index, self.row_ref.as_deref()) {
            (Some(table), Some(index), Some(row_ref)) => write!(f, "{table} row {index} ({row_ref}): {}", self.message),
            (Some(table), Some(index), None) => write!(f, "{table} row {index}: {}", self.message),
            (Some(table), None, _) => write!(f, "{table}: {}", self.message),
            (None, _, _) => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for TableLoadError {}

/// A validated, canonicalized user-supplied spacing table set paired with its SHA-256 digest.
///
/// The inner [`SpacingTableSet`] is immutable so [`Self::checksum_sha256`] always matches the
/// canonicalized table data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedSpacingTableSet {
    table_set: SpacingTableSet,
    checksum_sha256: String,
}

impl LoadedSpacingTableSet {
    /// Load, validate, canonicalize and checksum a user-supplied spacing table from JSON bytes.
    pub fn load_bytes(bytes: &[u8]) -> Result<Self, TableLoadError> {
        validation::load_bytes(bytes)
    }

    /// Load, validate, canonicalize and checksum a user-supplied spacing table from JSON text.
    pub fn load_str(text: &str) -> Result<Self, TableLoadError> {
        validation::load_bytes(text.as_bytes())
    }

    /// Load an optional user-supplied spacing table payload, returning
    /// [`TableLoadErrorKind::NotSupplied`] when no table was provided.
    pub fn load_optional(bytes: Option<&[u8]>) -> Result<Self, TableLoadError> {
        match bytes {
            Some(payload) => validation::load_bytes(payload),
            None => Err(TableLoadError::not_supplied()),
        }
    }

    /// Validate, canonicalize and checksum an in-memory [`SpacingTableSet`].
    pub fn from_table_set(table_set: SpacingTableSet) -> Result<Self, TableLoadError> {
        validation::validate_and_finalize(table_set)
    }

    /// Return the validated, canonically ordered spacing table set.
    pub fn table_set(&self) -> &SpacingTableSet {
        &self.table_set
    }

    /// Return the table-set identity and provenance metadata.
    pub fn metadata(&self) -> &TableMetadata {
        &self.table_set.metadata
    }

    /// Return the lowercase 64-character hex SHA-256 checksum over the canonical table JSON.
    pub fn checksum_sha256(&self) -> &str {
        &self.checksum_sha256
    }

    /// Whether the named table family has at least one row in this table set.
    pub fn has_table(&self, kind: TableKind) -> bool {
        self.row_count(kind) > 0
    }

    /// Return the number of rows in the named table family.
    pub fn row_count(&self, kind: TableKind) -> usize {
        match kind {
            TableKind::RatedImpulse => self.table_set.rated_impulse.len(),
            TableKind::ImpulseClearance => self.table_set.impulse_clearance.len(),
            TableKind::RationalisedVoltages => self.table_set.rationalised_voltages.len(),
            TableKind::Creepage => self.table_set.creepage.len(),
            TableKind::SteadyStateClearance => self.table_set.steady_state_clearance.len(),
            TableKind::AltitudeFactors => self.table_set.altitude_factors.len(),
        }
    }

    /// Require that a specific table family is populated in this loaded table set, returning
    /// [`TableLoadErrorKind::TableNotSupplied`] if it was omitted.
    pub fn require_table(&self, kind: TableKind) -> Result<(), TableLoadError> {
        if self.has_table(kind) {
            Ok(())
        } else {
            Err(TableLoadError::table_err(
                TableLoadErrorKind::TableNotSupplied,
                kind,
                format!("table `{kind}` is not supplied in spacing table set `{}`", self.table_set.metadata.id),
            ))
        }
    }

    /// Return all table families that are currently empty in this table set, in canonical order.
    pub fn missing_tables(&self) -> Vec<TableKind> {
        TableKind::ALL.into_iter().filter(|kind| !self.has_table(*kind)).collect()
    }

    /// Prefer pretty JSON, falling back to the validated compact encoding to fit the byte limit.
    /// Append a newline only when there is room.
    pub fn encode(&self) -> Result<Vec<u8>, TableLoadError> {
        let mut bytes =
            serde_json::to_vec_pretty(&self.table_set).map_err(|error| TableLoadError::top(TableLoadErrorKind::Syntax, error.to_string()))?;
        if bytes.len() > MAX_TABLE_BYTES {
            bytes = serde_json::to_vec(&self.table_set).map_err(|error| TableLoadError::top(TableLoadErrorKind::Syntax, error.to_string()))?;
        }
        if bytes.len() < MAX_TABLE_BYTES {
            bytes.push(b'\n');
        }
        Ok(bytes)
    }
}

/// Require an already-loaded user spacing table for a check or derivation, returning
/// [`TableLoadErrorKind::NotSupplied`] when none is configured.
pub fn require_supplied(table: Option<&LoadedSpacingTableSet>) -> Result<&LoadedSpacingTableSet, TableLoadError> {
    table.ok_or_else(TableLoadError::not_supplied)
}

/// Decode the published string representation of an enum, refusing singleton maps and non-strings.
fn string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    let value = String::deserialize(deserializer)?;
    T::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(value))
}

/// Decode an optional string enum when present; explicit `null` and singleton maps are refused.
fn present_string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    string_enum(deserializer).map(Some)
}

/// Optional fields may be omitted, but explicit `null` is refused rather than treated as absent.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}
