//! Bounded decoding, row-level validation, canonical sorting and SHA-256 checksumming
//! for user-supplied spacing table sets.

use super::{
    AltitudeFactorRow, CreepageRow, FORMAT, FieldCondition, ImpulseClearanceRow, LoadedSpacingTableSet, MAX_ALTITUDE_FACTOR_PPM, MAX_ALTITUDE_M,
    MAX_DISTANCE_NM, MAX_FREQUENCY_HZ, MAX_ROWS_PER_TABLE, MAX_TABLE_BYTES, MAX_VOLTAGE_V, MIN_ALTITUDE_FACTOR_PPM, RatedImpulseRow,
    RationalisedVoltageRow, RowProvenance, SpacingTableSet, SteadyStateClearanceRow, SurfaceKind, TableKind, TableLoadError, TableLoadErrorKind,
    TableMetadata, present,
};
use crate::board::materials::MaterialGroup;
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SHORT_TEXT_CHARS: usize = 80;
const MAX_NOTE_CHARS: usize = 200;

/// Require named fields without collecting into a map that would discard duplicate keys.
pub(super) fn object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    struct Object<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Object(std::marker::PhantomData))
}

/// Decode a complete JSON object, rejecting any trailing input.
fn parse_object<'de, T: Deserialize<'de>>(text: &'de str) -> serde_json::Result<T> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = object(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

/// Top-level JSON envelope capturing raw table row slices so syntax or type errors inside
/// any row report the exact table family and zero-based input row index.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEnvelope<'a> {
    format: String,
    #[serde(borrow)]
    metadata: &'a RawValue,
    #[serde(borrow, default, deserialize_with = "present")]
    rated_impulse: Option<Vec<&'a RawValue>>,
    #[serde(borrow, default, deserialize_with = "present")]
    impulse_clearance: Option<Vec<&'a RawValue>>,
    #[serde(borrow, default, deserialize_with = "present")]
    rationalised_voltages: Option<Vec<&'a RawValue>>,
    #[serde(borrow, default, deserialize_with = "present")]
    creepage: Option<Vec<&'a RawValue>>,
    #[serde(borrow, default, deserialize_with = "present")]
    steady_state_clearance: Option<Vec<&'a RawValue>>,
    #[serde(borrow, default, deserialize_with = "present")]
    altitude_factors: Option<Vec<&'a RawValue>>,
}

/// Best-effort probe used only after a row fails typed deserialization, to recover its
/// `provenance.row_ref` label for diagnostics when that field was syntactically intact.
#[derive(Deserialize)]
struct RowRefProbe {
    #[serde(default)]
    provenance: Option<ProvenanceRefProbe>,
}

/// Inner probe for [`RowRefProbe`].
#[derive(Deserialize)]
struct ProvenanceRefProbe {
    #[serde(default)]
    row_ref: Option<String>,
}

/// Pairs a decoded row with its zero-based index in the caller's original input array so
/// sorting and cross-row checks always report the caller's row index.
struct IndexedRow<T> {
    index: usize,
    row: T,
}

/// Decode, validate, canonicalize and checksum a user-supplied spacing table payload.
pub(super) fn load_bytes(bytes: &[u8]) -> Result<LoadedSpacingTableSet, TableLoadError> {
    if bytes.len() > MAX_TABLE_BYTES {
        return Err(TableLoadError::top(
            TableLoadErrorKind::SizeLimitExceeded,
            format!("spacing table payload is {} bytes, exceeding the {MAX_TABLE_BYTES}-byte limit", bytes.len()),
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|error| TableLoadError::top(TableLoadErrorKind::Syntax, format!("spacing table is not valid UTF-8: {error}")))?;
    let envelope: RawEnvelope<'_> = parse_object(text).map_err(|error| TableLoadError::top(TableLoadErrorKind::Syntax, error.to_string()))?;
    validate_format(&envelope.format)?;
    let metadata: TableMetadata = parse_object(envelope.metadata.get())
        .map_err(|error| TableLoadError::top(TableLoadErrorKind::Syntax, format!("invalid spacing table metadata: {error}")))?;

    let table_set = SpacingTableSet {
        format: envelope.format,
        metadata,
        rated_impulse: decode_rows(TableKind::RatedImpulse, envelope.rated_impulse)?,
        impulse_clearance: decode_rows(TableKind::ImpulseClearance, envelope.impulse_clearance)?,
        rationalised_voltages: decode_rows(TableKind::RationalisedVoltages, envelope.rationalised_voltages)?,
        creepage: decode_rows(TableKind::Creepage, envelope.creepage)?,
        steady_state_clearance: decode_rows(TableKind::SteadyStateClearance, envelope.steady_state_clearance)?,
        altitude_factors: decode_rows(TableKind::AltitudeFactors, envelope.altitude_factors)?,
    };
    validate_and_finalize(table_set)
}

/// Validate an in-memory [`SpacingTableSet`], sort every table into canonical order, and
/// compute its deterministic SHA-256 checksum.
pub(super) fn validate_and_finalize(table_set: SpacingTableSet) -> Result<LoadedSpacingTableSet, TableLoadError> {
    validate_format(&table_set.format)?;
    validate_metadata(&table_set.metadata)?;

    if table_set.rated_impulse.is_empty()
        && table_set.impulse_clearance.is_empty()
        && table_set.rationalised_voltages.is_empty()
        && table_set.creepage.is_empty()
        && table_set.steady_state_clearance.is_empty()
        && table_set.altitude_factors.is_empty()
    {
        return Err(TableLoadError::top(TableLoadErrorKind::EmptyTableSet, "spacing table set contains no rows in any table family"));
    }

    let canonical = SpacingTableSet {
        format: table_set.format,
        metadata: table_set.metadata,
        rated_impulse: validate_rated_impulse(table_set.rated_impulse)?,
        impulse_clearance: validate_impulse_clearance(table_set.impulse_clearance)?,
        rationalised_voltages: validate_rationalised_voltages(table_set.rationalised_voltages)?,
        creepage: validate_creepage(table_set.creepage)?,
        steady_state_clearance: validate_steady_state_clearance(table_set.steady_state_clearance)?,
        altitude_factors: validate_altitude_factors(table_set.altitude_factors)?,
    };

    let canonical_json = serde_json::to_vec(&canonical).map_err(|error| TableLoadError::top(TableLoadErrorKind::Syntax, error.to_string()))?;
    if canonical_json.len() > MAX_TABLE_BYTES {
        return Err(TableLoadError::top(
            TableLoadErrorKind::SizeLimitExceeded,
            format!("canonical spacing table JSON is {} bytes, exceeding the {MAX_TABLE_BYTES}-byte limit", canonical_json.len()),
        ));
    }
    let checksum_sha256 = format!("{:x}", Sha256::digest(&canonical_json));
    Ok(LoadedSpacingTableSet { table_set: canonical, checksum_sha256 })
}

/// Verify the schema format header before interpreting metadata or table rows.
fn validate_format(format: &str) -> Result<(), TableLoadError> {
    if format != FORMAT {
        return Err(TableLoadError::top(
            TableLoadErrorKind::UnsupportedFormat,
            format!("unsupported spacing table format {format:?}; expected {FORMAT:?}"),
        ));
    }
    Ok(())
}

/// Decode one optional table array row-by-row while enforcing [`MAX_ROWS_PER_TABLE`].
fn decode_rows<T: serde::de::DeserializeOwned>(table: TableKind, raw_rows: Option<Vec<&RawValue>>) -> Result<Vec<T>, TableLoadError> {
    let Some(raw_rows) = raw_rows else {
        return Ok(Vec::new());
    };
    if raw_rows.len() > MAX_ROWS_PER_TABLE {
        return Err(TableLoadError::table_err(
            TableLoadErrorKind::RowLimitExceeded,
            table,
            format!("contains {} rows, exceeding the maximum of {MAX_ROWS_PER_TABLE} rows per table", raw_rows.len()),
        ));
    }
    let mut rows = Vec::with_capacity(raw_rows.len());
    for (index, raw) in raw_rows.into_iter().enumerate() {
        match parse_object::<T>(raw.get()) {
            Ok(row) => rows.push(row),
            Err(error) => {
                let row_ref = probe_row_ref(raw.get());
                return Err(TableLoadError::row_err(TableLoadErrorKind::CorruptedRow, table, index, row_ref, error.to_string()));
            }
        }
    }
    Ok(rows)
}

/// Attempt to read `provenance.row_ref` from a raw JSON row for clearer corruption messages.
fn probe_row_ref(raw_json: &str) -> Option<String> {
    let probe: RowRefProbe = serde_json::from_str(raw_json).ok()?;
    let row_ref = probe.provenance?.row_ref?;
    if valid_text(&row_ref, MAX_SHORT_TEXT_CHARS) { Some(row_ref) } else { None }
}

/// Validate table-set identity, positive version, optional bounds and offline provenance.
fn validate_metadata(metadata: &TableMetadata) -> Result<(), TableLoadError> {
    check_metadata_text("table id", &metadata.id, MAX_SHORT_TEXT_CHARS)?;
    check_metadata_text("standard name", &metadata.standard, MAX_SHORT_TEXT_CHARS)?;
    check_metadata_text("standard edition", &metadata.edition, MAX_SHORT_TEXT_CHARS)?;
    if metadata.table_version == 0 {
        return Err(TableLoadError::top(TableLoadErrorKind::InvalidMetadata, "table_version must be at least 1"));
    }
    if let Some(hz) = metadata.max_frequency_hz
        && !(1..=MAX_FREQUENCY_HZ).contains(&hz)
    {
        return Err(TableLoadError::top(
            TableLoadErrorKind::InvalidMetadata,
            format!("max_frequency_hz must be from 1 to {MAX_FREQUENCY_HZ} whole hertz"),
        ));
    }
    if let Some(altitude) = metadata.reference_altitude_m
        && altitude > MAX_ALTITUDE_M
    {
        return Err(TableLoadError::top(
            TableLoadErrorKind::InvalidMetadata,
            format!("reference_altitude_m must be from 0 to {MAX_ALTITUDE_M} whole metres"),
        ));
    }
    metadata.source.validate().map_err(|message| TableLoadError::top(TableLoadErrorKind::InvalidMetadata, message))
}

/// Validate `rated_impulse` rows for bounds, provenance, uniqueness, and monotonicity across
/// both supply voltage and overvoltage category.
fn validate_rated_impulse(rows: Vec<RatedImpulseRow>) -> Result<Vec<RatedImpulseRow>, TableLoadError> {
    let table = TableKind::RatedImpulse;
    check_row_limit(table, rows.len())?;
    let mut row_refs = BTreeSet::new();
    let mut indexed = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        validate_provenance(table, index, &row.provenance, &mut row_refs)?;
        let row_ref = Some(row.provenance.row_ref.clone());
        if !(1..=MAX_VOLTAGE_V).contains(&row.max_line_to_neutral_rms_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("max_line_to_neutral_rms_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        if !(1..=MAX_VOLTAGE_V).contains(&row.rated_impulse_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("rated_impulse_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        indexed.push(IndexedRow { index, row });
    }

    indexed.sort_by_key(|item| (item.row.overvoltage_category, item.row.max_line_to_neutral_rms_v, item.index));
    for pair in indexed.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if prev.row.overvoltage_category == curr.row.overvoltage_category {
            if prev.row.max_line_to_neutral_rms_v == curr.row.max_line_to_neutral_rms_v {
                return Err(duplicate_key_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "overvoltage_category={}, max_line_to_neutral_rms_v={}",
                        curr.row.overvoltage_category.name(),
                        curr.row.max_line_to_neutral_rms_v
                    ),
                ));
            }
            if curr.row.rated_impulse_v < prev.row.rated_impulse_v {
                return Err(monotonicity_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "rated_impulse_v {} V drops below {} V from an earlier voltage band in OVC {}",
                        curr.row.rated_impulse_v,
                        prev.row.rated_impulse_v,
                        curr.row.overvoltage_category.name()
                    ),
                ));
            }
        }
    }

    let mut by_voltage: Vec<&IndexedRow<RatedImpulseRow>> = indexed.iter().collect();
    by_voltage.sort_by_key(|item| (item.row.max_line_to_neutral_rms_v, item.row.overvoltage_category, item.index));
    for pair in by_voltage.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.row.max_line_to_neutral_rms_v == curr.row.max_line_to_neutral_rms_v && curr.row.rated_impulse_v < prev.row.rated_impulse_v {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "rated_impulse_v {} V for OVC {} drops below {} V for lower OVC {} at {} V",
                    curr.row.rated_impulse_v,
                    curr.row.overvoltage_category.name(),
                    prev.row.rated_impulse_v,
                    prev.row.overvoltage_category.name(),
                    curr.row.max_line_to_neutral_rms_v
                ),
            ));
        }
    }

    Ok(indexed.into_iter().map(|item| item.row).collect())
}

/// Validate `impulse_clearance` rows for bounds, provenance, uniqueness, and monotonicity
/// across impulse voltage, pollution degree, and field uniformity condition.
fn validate_impulse_clearance(rows: Vec<ImpulseClearanceRow>) -> Result<Vec<ImpulseClearanceRow>, TableLoadError> {
    let table = TableKind::ImpulseClearance;
    check_row_limit(table, rows.len())?;
    let mut row_refs = BTreeSet::new();
    let mut indexed = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        validate_provenance(table, index, &row.provenance, &mut row_refs)?;
        let row_ref = Some(row.provenance.row_ref.clone());
        if !(1..=MAX_VOLTAGE_V).contains(&row.rated_impulse_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("rated_impulse_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        if !(1..=MAX_DISTANCE_NM).contains(&row.clearance_nm) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("clearance_nm must be from 1 to {MAX_DISTANCE_NM} whole nanometres"),
            ));
        }
        indexed.push(IndexedRow { index, row });
    }

    indexed.sort_by_key(|item| (item.row.field_condition, item.row.pollution_degree, item.row.surface, item.row.rated_impulse_v, item.index));
    for pair in indexed.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if prev.row.field_condition == curr.row.field_condition
            && prev.row.pollution_degree == curr.row.pollution_degree
            && prev.row.surface == curr.row.surface
            && prev.row.rated_impulse_v == curr.row.rated_impulse_v
        {
            return Err(duplicate_key_error(
                table,
                curr,
                prev,
                format!(
                    "field_condition={}, pollution_degree={}, surface={}, rated_impulse_v={}",
                    curr.row.field_condition.name(),
                    curr.row.pollution_degree.name(),
                    curr.row.surface.map_or("general", SurfaceKind::name),
                    curr.row.rated_impulse_v
                ),
            ));
        }
    }

    for surface in [SurfaceKind::PrintedWiring, SurfaceKind::Other] {
        let mut applicable: Vec<_> = indexed.iter().filter(|item| item.row.surface.is_none_or(|s| s == surface)).collect();
        validate_impulse_order(&mut applicable)?;
    }
    Ok(indexed.into_iter().map(|item| item.row).collect())
}

/// General and specific rows may coexist at one key. Sort ties by distance in the
/// expected direction so the adjacent boundary compares the two worst extremes.
fn validate_impulse_order(rows: &mut [&IndexedRow<ImpulseClearanceRow>]) -> Result<(), TableLoadError> {
    let table = TableKind::ImpulseClearance;
    rows.sort_by_key(|item| (item.row.field_condition, item.row.pollution_degree, item.row.rated_impulse_v, item.row.clearance_nm));
    for pair in rows.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.row.field_condition == curr.row.field_condition
            && prev.row.pollution_degree == curr.row.pollution_degree
            && curr.row.clearance_nm < prev.row.clearance_nm
        {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "clearance_nm {} nm at {} V drops below {} nm at {} V",
                    curr.row.clearance_nm, curr.row.rated_impulse_v, prev.row.clearance_nm, prev.row.rated_impulse_v
                ),
            ));
        }
    }

    rows.sort_by_key(|item| (item.row.field_condition, item.row.rated_impulse_v, item.row.pollution_degree, item.row.clearance_nm));
    for pair in rows.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.row.field_condition == curr.row.field_condition
            && prev.row.rated_impulse_v == curr.row.rated_impulse_v
            && curr.row.clearance_nm < prev.row.clearance_nm
        {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "clearance_nm {} nm for {} drops below {} nm for lower pollution degree {}",
                    curr.row.clearance_nm,
                    curr.row.pollution_degree.name(),
                    prev.row.clearance_nm,
                    prev.row.pollution_degree.name()
                ),
            ));
        }
    }

    rows.sort_by_key(|item| (item.row.pollution_degree, item.row.rated_impulse_v, item.row.field_condition, Reverse(item.row.clearance_nm)));
    for pair in rows.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.row.pollution_degree == curr.row.pollution_degree
            && prev.row.rated_impulse_v == curr.row.rated_impulse_v
            && matches!((prev.row.field_condition, curr.row.field_condition), (FieldCondition::Inhomogeneous, FieldCondition::Homogeneous))
            && curr.row.clearance_nm > prev.row.clearance_nm
        {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "homogeneous clearance_nm {} nm exceeds inhomogeneous clearance_nm {} nm at {} V",
                    curr.row.clearance_nm, prev.row.clearance_nm, curr.row.rated_impulse_v
                ),
            ));
        }
    }

    Ok(())
}

/// Validate `rationalised_voltages` rows for bounds, line-to-earth consistency, uniqueness,
/// and non-decreasing rationalised voltages within each supply topology.
fn validate_rationalised_voltages(rows: Vec<RationalisedVoltageRow>) -> Result<Vec<RationalisedVoltageRow>, TableLoadError> {
    let table = TableKind::RationalisedVoltages;
    check_row_limit(table, rows.len())?;
    let mut row_refs = BTreeSet::new();
    let mut indexed = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        validate_provenance(table, index, &row.provenance, &mut row_refs)?;
        let row_ref = Some(row.provenance.row_ref.clone());
        if !(1..=MAX_VOLTAGE_V).contains(&row.nominal_rms_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("nominal_rms_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        if !(1..=MAX_VOLTAGE_V).contains(&row.rationalised_line_to_line_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("rationalised_line_to_line_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        if let Some(ln) = row.nominal_line_to_neutral_v
            && !(1..=row.nominal_rms_v).contains(&ln)
        {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("nominal_line_to_neutral_v must be from 1 to nominal_rms_v ({} V)", row.nominal_rms_v),
            ));
        }
        if let Some(earth) = row.rationalised_line_to_earth_v
            && !(1..=row.rationalised_line_to_line_v).contains(&earth)
        {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("rationalised_line_to_earth_v must be from 1 to rationalised_line_to_line_v ({} V)", row.rationalised_line_to_line_v),
            ));
        }
        indexed.push(IndexedRow { index, row });
    }

    indexed.sort_by_key(|item| (item.row.system, item.row.nominal_rms_v, item.row.nominal_line_to_neutral_v, item.index));
    for pair in indexed.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if prev.row.system == curr.row.system {
            if prev.row.nominal_rms_v == curr.row.nominal_rms_v && prev.row.nominal_line_to_neutral_v == curr.row.nominal_line_to_neutral_v {
                return Err(duplicate_key_error(
                    table,
                    curr,
                    prev,
                    format!("system={}, nominal_rms_v={}", curr.row.system.name(), curr.row.nominal_rms_v),
                ));
            }
            if curr.row.rationalised_line_to_line_v < prev.row.rationalised_line_to_line_v {
                return Err(monotonicity_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "rationalised_line_to_line_v {} V at nominal {} V drops below {} V at nominal {} V",
                        curr.row.rationalised_line_to_line_v, curr.row.nominal_rms_v, prev.row.rationalised_line_to_line_v, prev.row.nominal_rms_v
                    ),
                ));
            }
        }
    }

    let mut earth_with_ln: Vec<(&IndexedRow<RationalisedVoltageRow>, u32, u32)> =
        indexed.iter().filter_map(|item| Some((item, item.row.nominal_line_to_neutral_v?, item.row.rationalised_line_to_earth_v?))).collect();
    earth_with_ln.sort_by_key(|(item, ln, _)| (item.row.system, *ln, item.row.nominal_rms_v, item.index));
    for pair in earth_with_ln.windows(2) {
        let ((prev, prev_ln, prev_earth), (curr, curr_ln, curr_earth)) = (pair[0], pair[1]);
        if prev.row.system == curr.row.system && curr_earth < prev_earth {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "rationalised_line_to_earth_v {curr_earth} V at nominal L-N {curr_ln} V drops below {prev_earth} V at nominal L-N {prev_ln} V"
                ),
            ));
        }
    }

    // Nominal RMS applies even when only one of the rows specifies line-to-neutral.
    let earth_by_rms: Vec<_> = indexed.iter().filter_map(|item| Some((item, item.row.rationalised_line_to_earth_v?))).collect();
    for pair in earth_by_rms.windows(2) {
        let ((prev, prev_earth), (curr, curr_earth)) = (pair[0], pair[1]);
        if prev.row.system == curr.row.system && curr_earth < prev_earth {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "rationalised_line_to_earth_v {curr_earth} V at nominal {} V drops below {prev_earth} V at nominal {} V",
                    curr.row.nominal_rms_v, prev.row.nominal_rms_v
                ),
            ));
        }
    }

    Ok(indexed.into_iter().map(|item| item.row).collect())
}

/// Validate `creepage` rows for bounds, surface/material-group consistency, provenance,
/// uniqueness, and monotonicity across voltage, pollution degree, and material group.
fn validate_creepage(rows: Vec<CreepageRow>) -> Result<Vec<CreepageRow>, TableLoadError> {
    let table = TableKind::Creepage;
    check_row_limit(table, rows.len())?;
    let mut row_refs = BTreeSet::new();
    let mut scope_by_surface_pd: BTreeMap<(SurfaceKind, super::PollutionDegree), (bool, String)> = BTreeMap::new();
    let mut indexed = Vec::with_capacity(rows.len());

    for (index, row) in rows.into_iter().enumerate() {
        validate_provenance(table, index, &row.provenance, &mut row_refs)?;
        let row_ref = Some(row.provenance.row_ref.clone());
        if !(1..=MAX_VOLTAGE_V).contains(&row.rms_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("rms_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        if !(1..=MAX_DISTANCE_NM).contains(&row.creepage_nm) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("creepage_nm must be from 1 to {MAX_DISTANCE_NM} whole nanometres"),
            ));
        }
        if row.surface == SurfaceKind::Other && row.material_group.is_none() {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                "creepage rows for `other` surfaces require a material_group",
            ));
        }
        let scope_key = (row.surface, row.pollution_degree);
        let has_group = row.material_group.is_some();
        if let Some((expected_has_group, first_ref)) = scope_by_surface_pd.get(&scope_key) {
            if *expected_has_group != has_group {
                return Err(TableLoadError::row_err(
                    TableLoadErrorKind::CorruptedRow,
                    table,
                    index,
                    row_ref,
                    format!(
                        "mixes omitted and explicit material_group for ({}, {}), conflicting with row ({first_ref})",
                        row.surface.name(),
                        row.pollution_degree.name()
                    ),
                ));
            }
        } else {
            scope_by_surface_pd.insert(scope_key, (has_group, row.provenance.row_ref.clone()));
        }
        indexed.push(IndexedRow { index, row });
    }

    indexed.sort_by_key(|item| (item.row.surface, item.row.pollution_degree, item.row.material_group, item.row.rms_v, item.index));
    for pair in indexed.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if prev.row.surface == curr.row.surface
            && prev.row.pollution_degree == curr.row.pollution_degree
            && prev.row.material_group == curr.row.material_group
        {
            if prev.row.rms_v == curr.row.rms_v {
                return Err(duplicate_key_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "surface={}, pollution_degree={}, material_group={}, rms_v={}",
                        curr.row.surface.name(),
                        curr.row.pollution_degree.name(),
                        curr.row.material_group.map_or("any", crate::board::materials::MaterialGroup::name),
                        curr.row.rms_v
                    ),
                ));
            }
            if curr.row.creepage_nm < prev.row.creepage_nm {
                return Err(monotonicity_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "creepage_nm {} nm at {} V drops below {} nm at {} V",
                        curr.row.creepage_nm, curr.row.rms_v, prev.row.creepage_nm, prev.row.rms_v
                    ),
                ));
            }
        }
    }

    let mut by_pd: Vec<&IndexedRow<CreepageRow>> = indexed.iter().collect();
    by_pd.sort_by_key(|item| (item.row.surface, item.row.rms_v, item.row.pollution_degree, item.index));
    // A material-independent row applies to every group, not a separate fifth group.
    for group in [MaterialGroup::One, MaterialGroup::Two, MaterialGroup::ThreeA, MaterialGroup::ThreeB] {
        let mut previous = None::<&IndexedRow<CreepageRow>>;
        for curr in by_pd.iter().copied().filter(|item| item.row.material_group.is_none_or(|value| value == group)) {
            if let Some(prev) = previous
                && prev.row.surface == curr.row.surface
                && prev.row.rms_v == curr.row.rms_v
                && curr.row.creepage_nm < prev.row.creepage_nm
            {
                return Err(monotonicity_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "creepage_nm {} nm for {} drops below {} nm for lower pollution degree {}",
                        curr.row.creepage_nm,
                        curr.row.pollution_degree.name(),
                        prev.row.creepage_nm,
                        prev.row.pollution_degree.name()
                    ),
                ));
            }
            previous = Some(curr);
        }
    }

    let mut by_group: Vec<&IndexedRow<CreepageRow>> = indexed.iter().collect();
    by_group.sort_by_key(|item| (item.row.surface, item.row.pollution_degree, item.row.rms_v, item.row.material_group, item.index));
    for pair in by_group.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.row.surface == curr.row.surface
            && prev.row.pollution_degree == curr.row.pollution_degree
            && prev.row.rms_v == curr.row.rms_v
            && let (Some(prev_group), Some(curr_group)) = (prev.row.material_group, curr.row.material_group)
            && curr.row.creepage_nm < prev.row.creepage_nm
        {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "creepage_nm {} nm for material group {} drops below {} nm for higher-CTI group {}",
                    curr.row.creepage_nm,
                    curr_group.name(),
                    prev.row.creepage_nm,
                    prev_group.name()
                ),
            ));
        }
    }

    Ok(indexed.into_iter().map(|item| item.row).collect())
}

/// Validate `steady_state_clearance` rows for bounds, provenance, uniqueness, and
/// monotonicity across peak voltage and field uniformity condition.
fn validate_steady_state_clearance(rows: Vec<SteadyStateClearanceRow>) -> Result<Vec<SteadyStateClearanceRow>, TableLoadError> {
    let table = TableKind::SteadyStateClearance;
    check_row_limit(table, rows.len())?;
    let mut row_refs = BTreeSet::new();
    let mut indexed = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        validate_provenance(table, index, &row.provenance, &mut row_refs)?;
        let row_ref = Some(row.provenance.row_ref.clone());
        if !(1..=MAX_VOLTAGE_V).contains(&row.peak_v) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("peak_v must be from 1 to {MAX_VOLTAGE_V} whole volts"),
            ));
        }
        if !(1..=MAX_DISTANCE_NM).contains(&row.clearance_nm) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("clearance_nm must be from 1 to {MAX_DISTANCE_NM} whole nanometres"),
            ));
        }
        indexed.push(IndexedRow { index, row });
    }

    indexed.sort_by_key(|item| (item.row.field_condition, item.row.peak_v, item.index));
    for pair in indexed.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if prev.row.field_condition == curr.row.field_condition {
            if prev.row.peak_v == curr.row.peak_v {
                return Err(duplicate_key_error(
                    table,
                    curr,
                    prev,
                    format!("field_condition={}, peak_v={}", curr.row.field_condition.name(), curr.row.peak_v),
                ));
            }
            if curr.row.clearance_nm < prev.row.clearance_nm {
                return Err(monotonicity_error(
                    table,
                    curr,
                    prev,
                    format!(
                        "clearance_nm {} nm at {} V drops below {} nm at {} V",
                        curr.row.clearance_nm, curr.row.peak_v, prev.row.clearance_nm, prev.row.peak_v
                    ),
                ));
            }
        }
    }

    let mut by_field: Vec<&IndexedRow<SteadyStateClearanceRow>> = indexed.iter().collect();
    by_field.sort_by_key(|item| (item.row.peak_v, item.row.field_condition, item.index));
    for pair in by_field.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        if prev.row.peak_v == curr.row.peak_v
            && matches!((prev.row.field_condition, curr.row.field_condition), (FieldCondition::Inhomogeneous, FieldCondition::Homogeneous))
            && curr.row.clearance_nm > prev.row.clearance_nm
        {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "homogeneous clearance_nm {} nm exceeds inhomogeneous clearance_nm {} nm at {} V",
                    curr.row.clearance_nm, prev.row.clearance_nm, curr.row.peak_v
                ),
            ));
        }
    }

    Ok(indexed.into_iter().map(|item| item.row).collect())
}

/// Validate `altitude_factors` rows for altitude/multiplier bounds, provenance, uniqueness,
/// and non-decreasing multiplication factors with rising altitude.
fn validate_altitude_factors(rows: Vec<AltitudeFactorRow>) -> Result<Vec<AltitudeFactorRow>, TableLoadError> {
    let table = TableKind::AltitudeFactors;
    check_row_limit(table, rows.len())?;
    let mut row_refs = BTreeSet::new();
    let mut indexed = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        validate_provenance(table, index, &row.provenance, &mut row_refs)?;
        let row_ref = Some(row.provenance.row_ref.clone());
        if row.altitude_m > MAX_ALTITUDE_M {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("altitude_m must be from 0 to {MAX_ALTITUDE_M} whole metres"),
            ));
        }
        if !(MIN_ALTITUDE_FACTOR_PPM..=MAX_ALTITUDE_FACTOR_PPM).contains(&row.factor_ppm) {
            return Err(TableLoadError::row_err(
                TableLoadErrorKind::CorruptedRow,
                table,
                index,
                row_ref,
                format!("factor_ppm must be from {MIN_ALTITUDE_FACTOR_PPM} to {MAX_ALTITUDE_FACTOR_PPM} parts per million"),
            ));
        }
        indexed.push(IndexedRow { index, row });
    }

    indexed.sort_by_key(|item| (item.row.altitude_m, item.index));
    for pair in indexed.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if prev.row.altitude_m == curr.row.altitude_m {
            return Err(duplicate_key_error(table, curr, prev, format!("altitude_m={}", curr.row.altitude_m)));
        }
        if curr.row.factor_ppm < prev.row.factor_ppm {
            return Err(monotonicity_error(
                table,
                curr,
                prev,
                format!(
                    "factor_ppm {} at {} m drops below {} at {} m",
                    curr.row.factor_ppm, curr.row.altitude_m, prev.row.factor_ppm, prev.row.altitude_m
                ),
            ));
        }
    }

    Ok(indexed.into_iter().map(|item| item.row).collect())
}

/// Enforce [`MAX_ROWS_PER_TABLE`] on in-memory table construction as well as byte decoding.
fn check_row_limit(table: TableKind, len: usize) -> Result<(), TableLoadError> {
    if len > MAX_ROWS_PER_TABLE {
        return Err(TableLoadError::table_err(
            TableLoadErrorKind::RowLimitExceeded,
            table,
            format!("contains {len} rows, exceeding the maximum of {MAX_ROWS_PER_TABLE} rows per table"),
        ));
    }
    Ok(())
}

/// Validate per-row clause, unique `row_ref`, and optional note text.
fn validate_provenance(table: TableKind, index: usize, provenance: &RowProvenance, seen_refs: &mut BTreeSet<String>) -> Result<(), TableLoadError> {
    let row_ref = valid_text(&provenance.row_ref, MAX_SHORT_TEXT_CHARS).then(|| provenance.row_ref.clone());
    if !valid_text(&provenance.clause, MAX_SHORT_TEXT_CHARS) {
        return Err(TableLoadError::row_err(
            TableLoadErrorKind::CorruptedRow,
            table,
            index,
            row_ref,
            format!("provenance.clause requires 1 to {MAX_SHORT_TEXT_CHARS} characters, without surrounding whitespace or control characters"),
        ));
    }
    if row_ref.is_none() {
        return Err(TableLoadError::row_err(
            TableLoadErrorKind::CorruptedRow,
            table,
            index,
            None,
            format!("provenance.row_ref requires 1 to {MAX_SHORT_TEXT_CHARS} characters, without surrounding whitespace or control characters"),
        ));
    }
    if let Some(note) = &provenance.note
        && !valid_text(note, MAX_NOTE_CHARS)
    {
        return Err(TableLoadError::row_err(
            TableLoadErrorKind::CorruptedRow,
            table,
            index,
            row_ref,
            format!("provenance.note requires 1 to {MAX_NOTE_CHARS} characters, without surrounding whitespace or control characters"),
        ));
    }
    if !seen_refs.insert(provenance.row_ref.clone()) {
        return Err(TableLoadError::row_err(
            TableLoadErrorKind::CorruptedRow,
            table,
            index,
            row_ref,
            format!("duplicate provenance.row_ref `{}` within table `{table}`", provenance.row_ref),
        ));
    }
    Ok(())
}

/// Format a duplicate logical-key error naming both the offending and earlier rows.
fn duplicate_key_error<T: HasProvenance>(table: TableKind, dup: &IndexedRow<T>, first: &IndexedRow<T>, key: String) -> TableLoadError {
    TableLoadError::row_err(
        TableLoadErrorKind::CorruptedRow,
        table,
        dup.index,
        Some(dup.row.provenance().row_ref.clone()),
        format!("duplicate key ({key}); conflicts with row {} ({})", first.index, first.row.provenance().row_ref),
    )
}

/// Format a monotonicity error naming both the offending row and the earlier reference row.
fn monotonicity_error<T: HasProvenance>(table: TableKind, curr: &IndexedRow<T>, prev: &IndexedRow<T>, detail: String) -> TableLoadError {
    TableLoadError::row_err(
        TableLoadErrorKind::CorruptedRow,
        table,
        curr.index,
        Some(curr.row.provenance().row_ref.clone()),
        format!("{detail} (compared against row {} ({}))", prev.index, prev.row.provenance().row_ref),
    )
}

/// Internal accessor allowing generic cross-row diagnostics to cite `row_ref`.
trait HasProvenance {
    /// Return this row's validated provenance metadata.
    fn provenance(&self) -> &RowProvenance;
}

impl HasProvenance for RatedImpulseRow {
    /// Return the row's provenance metadata.
    fn provenance(&self) -> &RowProvenance {
        &self.provenance
    }
}

impl HasProvenance for ImpulseClearanceRow {
    /// Return the row's provenance metadata.
    fn provenance(&self) -> &RowProvenance {
        &self.provenance
    }
}

impl HasProvenance for RationalisedVoltageRow {
    /// Return the row's provenance metadata.
    fn provenance(&self) -> &RowProvenance {
        &self.provenance
    }
}

impl HasProvenance for CreepageRow {
    /// Return the row's provenance metadata.
    fn provenance(&self) -> &RowProvenance {
        &self.provenance
    }
}

impl HasProvenance for SteadyStateClearanceRow {
    /// Return the row's provenance metadata.
    fn provenance(&self) -> &RowProvenance {
        &self.provenance
    }
}

impl HasProvenance for AltitudeFactorRow {
    /// Return the row's provenance metadata.
    fn provenance(&self) -> &RowProvenance {
        &self.provenance
    }
}

/// Validate a required single-line metadata string and map failures to `InvalidMetadata`.
fn check_metadata_text(field: &str, value: &str, max: usize) -> Result<(), TableLoadError> {
    if valid_text(value, max) {
        Ok(())
    } else {
        Err(TableLoadError::top(
            TableLoadErrorKind::InvalidMetadata,
            format!("{field} requires 1 to {max} characters, without surrounding whitespace or control characters"),
        ))
    }
}

/// Whether `value` is non-empty, trimmed, control-free and within `max` Unicode scalar values.
fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.trim() == value && value.chars().count() <= max && !value.chars().any(char::is_control)
}
