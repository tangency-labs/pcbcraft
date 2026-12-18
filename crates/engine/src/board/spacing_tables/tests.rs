//! Unit tests for versioned, user-supplied spacing tables using strictly invented synthetic data.
//!
//! No IEC, IPC or other published standard table values appear in this test suite; every number
//! below is synthetic and explicitly marked as such.

use super::*;
use crate::board::materials::{MaterialGroup, Source};
use serde_json::{Value, json};

/// Build a synthetic provenance record for test rows.
fn prov(clause: &str, row_ref: &str) -> RowProvenance {
    RowProvenance { clause: clause.to_owned(), row_ref: row_ref.to_owned(), note: Some("synthetic test row".to_owned()) }
}

/// Build a complete, valid synthetic table set covering all six table families with invented numbers.
fn synthetic_table_set() -> SpacingTableSet {
    SpacingTableSet {
        format: FORMAT.to_owned(),
        metadata: TableMetadata {
            id: "synthetic-spacing-demo-v1".to_owned(),
            standard: "SYNTHETIC-TEST".to_owned(),
            edition: "ed1-synthetic".to_owned(),
            table_version: 1,
            synthetic: true,
            max_frequency_hz: Some(25_000),
            reference_altitude_m: Some(1_500),
            source: Source {
                document: "Invented synthetic spacing dataset (not any published standard)".to_owned(),
                revision: Some("rev-test-1".to_owned()),
                locator: Some("synthetic://unit-tests".to_owned()),
            },
        },
        rated_impulse: vec![
            RatedImpulseRow {
                max_line_to_neutral_rms_v: 111,
                overvoltage_category: OvervoltageCategory::One,
                rated_impulse_v: 777,
                provenance: prov("S.1", "SYN-RI-1"),
            },
            RatedImpulseRow {
                max_line_to_neutral_rms_v: 111,
                overvoltage_category: OvervoltageCategory::Two,
                rated_impulse_v: 1_444,
                provenance: prov("S.1", "SYN-RI-2"),
            },
            RatedImpulseRow {
                max_line_to_neutral_rms_v: 222,
                overvoltage_category: OvervoltageCategory::One,
                rated_impulse_v: 1_234,
                provenance: prov("S.1", "SYN-RI-3"),
            },
            RatedImpulseRow {
                max_line_to_neutral_rms_v: 222,
                overvoltage_category: OvervoltageCategory::Two,
                rated_impulse_v: 2_888,
                provenance: prov("S.1", "SYN-RI-4"),
            },
        ],
        impulse_clearance: vec![
            ImpulseClearanceRow {
                rated_impulse_v: 777,
                field_condition: FieldCondition::Inhomogeneous,
                pollution_degree: PollutionDegree::One,
                surface: None,
                clearance_nm: 123_000,
                provenance: prov("S.2", "SYN-IC-1"),
            },
            ImpulseClearanceRow {
                rated_impulse_v: 777,
                field_condition: FieldCondition::Homogeneous,
                pollution_degree: PollutionDegree::One,
                surface: None,
                clearance_nm: 111_000,
                provenance: prov("S.2", "SYN-IC-2"),
            },
            ImpulseClearanceRow {
                rated_impulse_v: 777,
                field_condition: FieldCondition::Inhomogeneous,
                pollution_degree: PollutionDegree::Two,
                surface: None,
                clearance_nm: 234_000,
                provenance: prov("S.2", "SYN-IC-3"),
            },
            ImpulseClearanceRow {
                rated_impulse_v: 1_444,
                field_condition: FieldCondition::Inhomogeneous,
                pollution_degree: PollutionDegree::Two,
                surface: None,
                clearance_nm: 654_000,
                provenance: prov("S.2", "SYN-IC-4"),
            },
            ImpulseClearanceRow {
                rated_impulse_v: 777,
                field_condition: FieldCondition::Inhomogeneous,
                pollution_degree: PollutionDegree::Two,
                surface: Some(SurfaceKind::PrintedWiring),
                clearance_nm: 145_000,
                provenance: prov("S.2", "SYN-IC-5"),
            },
        ],
        rationalised_voltages: vec![
            RationalisedVoltageRow {
                system: SupplySystem::ThreePhaseFourWire,
                nominal_rms_v: 210,
                nominal_line_to_neutral_v: Some(121),
                rationalised_line_to_line_v: 222,
                rationalised_line_to_earth_v: Some(133),
                provenance: prov("S.3", "SYN-RV-1"),
            },
            RationalisedVoltageRow {
                system: SupplySystem::ThreePhaseFourWire,
                nominal_rms_v: 370,
                nominal_line_to_neutral_v: Some(214),
                rationalised_line_to_line_v: 388,
                rationalised_line_to_earth_v: Some(233),
                provenance: prov("S.3", "SYN-RV-2"),
            },
            RationalisedVoltageRow {
                system: SupplySystem::SinglePhaseTwoWire,
                nominal_rms_v: 215,
                nominal_line_to_neutral_v: None,
                rationalised_line_to_line_v: 229,
                rationalised_line_to_earth_v: None,
                provenance: prov("S.3", "SYN-RV-3"),
            },
        ],
        creepage: vec![
            CreepageRow {
                rms_v: 111,
                pollution_degree: PollutionDegree::One,
                surface: SurfaceKind::PrintedWiring,
                material_group: None,
                creepage_nm: 321_000,
                provenance: prov("S.4", "SYN-CR-1"),
            },
            CreepageRow {
                rms_v: 111,
                pollution_degree: PollutionDegree::Two,
                surface: SurfaceKind::PrintedWiring,
                material_group: None,
                creepage_nm: 456_000,
                provenance: prov("S.4", "SYN-CR-2"),
            },
            CreepageRow {
                rms_v: 222,
                pollution_degree: PollutionDegree::Two,
                surface: SurfaceKind::PrintedWiring,
                material_group: None,
                creepage_nm: 987_000,
                provenance: prov("S.4", "SYN-CR-3"),
            },
            CreepageRow {
                rms_v: 222,
                pollution_degree: PollutionDegree::Two,
                surface: SurfaceKind::Other,
                material_group: Some(MaterialGroup::One),
                creepage_nm: 1_111_000,
                provenance: prov("S.4", "SYN-CR-4"),
            },
            CreepageRow {
                rms_v: 222,
                pollution_degree: PollutionDegree::Two,
                surface: SurfaceKind::Other,
                material_group: Some(MaterialGroup::ThreeB),
                creepage_nm: 2_468_000,
                provenance: prov("S.4", "SYN-CR-5"),
            },
        ],
        steady_state_clearance: vec![
            SteadyStateClearanceRow {
                peak_v: 444,
                field_condition: FieldCondition::Inhomogeneous,
                clearance_nm: 175_000,
                provenance: prov("S.7a", "SYN-SS-1"),
            },
            SteadyStateClearanceRow {
                peak_v: 444,
                field_condition: FieldCondition::Homogeneous,
                clearance_nm: 135_000,
                provenance: prov("S.7a", "SYN-SS-2"),
            },
            SteadyStateClearanceRow {
                peak_v: 888,
                field_condition: FieldCondition::Inhomogeneous,
                clearance_nm: 485_000,
                provenance: prov("S.7a", "SYN-SS-3"),
            },
        ],
        altitude_factors: vec![
            AltitudeFactorRow { altitude_m: 1_500, factor_ppm: 1_000_000, provenance: prov("S.A2", "SYN-AF-1") },
            AltitudeFactorRow { altitude_m: 2_750, factor_ppm: 1_123_000, provenance: prov("S.A2", "SYN-AF-2") },
            AltitudeFactorRow { altitude_m: 3_750, factor_ppm: 1_277_000, provenance: prov("S.A2", "SYN-AF-3") },
        ],
    }
}

/// Serialize the synthetic fixture as a mutable JSON value for targeted corruption tests.
fn synthetic_json() -> Value {
    let loaded = LoadedSpacingTableSet::from_table_set(synthetic_table_set()).unwrap();
    serde_json::from_slice(&loaded.encode().unwrap()).unwrap()
}

/// Valid synthetic tables load cleanly, record a 64-hex SHA-256 checksum, and round-trip losslessly.
#[test]
fn valid_synthetic_table_set_loads_and_round_trips_deterministically() {
    let loaded = LoadedSpacingTableSet::from_table_set(synthetic_table_set()).unwrap();
    assert_eq!(loaded.checksum_sha256().len(), 64);
    assert!(loaded.checksum_sha256().bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert!(loaded.missing_tables().is_empty());
    for kind in TableKind::ALL {
        assert!(loaded.has_table(kind));
        loaded.require_table(kind).unwrap();
    }

    let encoded = loaded.encode().unwrap();
    let reloaded = LoadedSpacingTableSet::load_bytes(&encoded).unwrap();
    assert_eq!(reloaded, loaded);
    assert_eq!(reloaded.encode().unwrap(), encoded);
    assert_eq!(reloaded.checksum_sha256(), loaded.checksum_sha256());
}

/// Row-order permutations canonicalize to the same digest, while any value or metadata change
/// alters the recorded SHA-256 checksum.
#[test]
fn checksum_is_order_invariant_and_sensitive_to_any_edit() {
    let mut reversed = synthetic_table_set();
    reversed.rated_impulse.reverse();
    reversed.impulse_clearance.reverse();
    reversed.rationalised_voltages.reverse();
    reversed.creepage.reverse();
    reversed.steady_state_clearance.reverse();
    reversed.altitude_factors.reverse();

    let canonical = LoadedSpacingTableSet::from_table_set(synthetic_table_set()).unwrap();
    let from_reversed = LoadedSpacingTableSet::from_table_set(reversed).unwrap();
    assert_eq!(from_reversed.checksum_sha256(), canonical.checksum_sha256());
    assert_eq!(from_reversed.encode().unwrap(), canonical.encode().unwrap());

    let mut edited_distance = synthetic_table_set();
    edited_distance.creepage[0].creepage_nm += 1;
    let edited_loaded = LoadedSpacingTableSet::from_table_set(edited_distance).unwrap();
    assert_ne!(edited_loaded.checksum_sha256(), canonical.checksum_sha256());

    let mut edited_version = synthetic_table_set();
    edited_version.metadata.table_version += 1;
    let edited_version_loaded = LoadedSpacingTableSet::from_table_set(edited_version).unwrap();
    assert_ne!(edited_version_loaded.checksum_sha256(), canonical.checksum_sha256());

    let mut edited_provenance = synthetic_table_set();
    edited_provenance.altitude_factors[0].provenance.note = Some("updated synthetic note".to_owned());
    let edited_prov_loaded = LoadedSpacingTableSet::from_table_set(edited_provenance).unwrap();
    assert_ne!(edited_prov_loaded.checksum_sha256(), canonical.checksum_sha256());
}

/// Missing user-supplied tables report `NotSupplied` explicitly instead of falling back to defaults.
#[test]
fn missing_table_reports_not_supplied() {
    let err = LoadedSpacingTableSet::load_optional(None).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::NotSupplied);
    assert_eq!(err.table, None);
    assert_eq!(err.row_index, None);
    assert!(err.to_string().contains("no user-supplied spacing table"));

    let err2 = require_supplied(None).unwrap_err();
    assert_eq!(err2.kind, TableLoadErrorKind::NotSupplied);
    assert_eq!(err2, err);

    let loaded = LoadedSpacingTableSet::from_table_set(synthetic_table_set()).unwrap();
    assert_eq!(require_supplied(Some(&loaded)).unwrap(), &loaded);
}

/// Partial table sets load and report missing table families explicitly when queried.
#[test]
fn partial_table_set_reports_absent_table_families() {
    let mut set = synthetic_table_set();
    set.rated_impulse.clear();
    set.impulse_clearance.clear();
    set.rationalised_voltages.clear();
    set.steady_state_clearance.clear();
    set.altitude_factors.clear();

    let loaded = LoadedSpacingTableSet::from_table_set(set).unwrap();
    assert!(loaded.has_table(TableKind::Creepage));
    assert_eq!(
        loaded.missing_tables(),
        vec![
            TableKind::RatedImpulse,
            TableKind::ImpulseClearance,
            TableKind::RationalisedVoltages,
            TableKind::SteadyStateClearance,
            TableKind::AltitudeFactors,
        ]
    );
    let err = loaded.require_table(TableKind::ImpulseClearance).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::TableNotSupplied);
    assert_eq!(err.table, Some(TableKind::ImpulseClearance));
    assert!(err.to_string().contains("impulse_clearance"));
    assert!(err.to_string().contains("synthetic-spacing-demo-v1"));
}

#[test]
fn compact_encoding_at_byte_limit_round_trips_without_newline() {
    let mut set = synthetic_table_set();
    set.altitude_factors.clear();
    set.rated_impulse.clear();
    let clause = "🧪".repeat(80);
    for i in 1..=512 {
        let mut provenance = prov(&clause, &format!("synthetic-{i}"));
        provenance.note = Some("x".to_owned());
        set.altitude_factors.push(AltitudeFactorRow { altitude_m: i, factor_ppm: 1_111_111, provenance: provenance.clone() });
        set.rated_impulse.push(RatedImpulseRow {
            max_line_to_neutral_rms_v: i,
            overvoltage_category: OvervoltageCategory::One,
            rated_impulse_v: 999,
            provenance,
        });
    }
    let mut remaining = MAX_TABLE_BYTES - serde_json::to_vec(&set).unwrap().len();
    let altitude = set.altitude_factors.iter_mut().map(|row| &mut row.provenance);
    let impulse = set.rated_impulse.iter_mut().map(|row| &mut row.provenance);
    for provenance in altitude.chain(impulse) {
        let extra = remaining.min(784);
        provenance.note = Some("🧪".repeat(extra / 4) + &"x".repeat(1 + extra % 4));
        remaining -= extra;
    }
    let compact = serde_json::to_vec(&set).unwrap();
    assert_eq!(compact.len(), MAX_TABLE_BYTES);
    let loaded = LoadedSpacingTableSet::load_bytes(&compact).unwrap();
    let encoded = loaded.encode().unwrap();
    assert_eq!(encoded.len(), MAX_TABLE_BYTES);
    assert_eq!(encoded.last(), Some(&b'}'));
    assert_eq!(LoadedSpacingTableSet::load_bytes(&encoded).unwrap().encode().unwrap(), encoded);
}

#[test]
fn format_precedes_version_specific_fields() {
    let future = br#"{"new_field":true,"format":"pcbcraft-spacing-table/2"}"#;
    let err = LoadedSpacingTableSet::load_bytes(future).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::UnsupportedFormat);
    let mut current = synthetic_json();
    current["new_field"] = json!(true);
    let err = LoadedSpacingTableSet::load_bytes(&serde_json::to_vec(&current).unwrap()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::Syntax);
}

#[test]
fn malformed_row_json_has_parser_location_not_row_identity() {
    let malformed = br#"{"format":"pcbcraft-spacing-table/1","metadata":{},"altitude_factors":[{"altitude_m":1,}]}"#;
    let err = LoadedSpacingTableSet::load_bytes(malformed).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::Syntax);
    assert_eq!((err.table, err.row_index), (None, None));
    assert!(err.to_string().contains("line 1 column"));
}

/// Syntactically valid JSON with a row decoding error identifies the table and
/// row index, plus `row_ref` when recoverable.
#[test]
fn json_corrupted_rows_name_table_index_and_row_ref() {
    // String where integer clearance_nm is expected at row index 2.
    let mut bad_type = synthetic_json();
    bad_type["impulse_clearance"][2]["clearance_nm"] = json!("not-a-number");
    let err = LoadedSpacingTableSet::load_str(&bad_type.to_string()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::ImpulseClearance));
    assert_eq!(err.row_index, Some(2));
    assert!(err.row_ref.is_some());
    assert!(err.to_string().contains("impulse_clearance row 2"));

    // Float-kind token `1.0` where integer rms_v is expected.
    let mut bad_float = synthetic_json();
    bad_float["creepage"][1]["rms_v"] = json!(111.0);
    let err = LoadedSpacingTableSet::load_str(&bad_float.to_string()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::Creepage));
    assert_eq!(err.row_index, Some(1));
    assert!(err.to_string().contains("floating point"));

    // Unknown field inside a row.
    let mut extra_field = synthetic_json();
    extra_field["altitude_factors"][1]["unexpected"] = json!(true);
    let err = LoadedSpacingTableSet::load_str(&extra_field.to_string()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::AltitudeFactors));
    assert_eq!(err.row_index, Some(1));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-AF-2"));

    // Explicit null on optional field.
    let mut explicit_null = synthetic_json();
    explicit_null["creepage"][0]["material_group"] = Value::Null;
    let err = LoadedSpacingTableSet::load_str(&explicit_null.to_string()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::Creepage));
    assert_eq!(err.row_index, Some(0));

    // Singleton enum map spelling is refused.
    let mut enum_map = synthetic_json();
    enum_map["rated_impulse"][0]["overvoltage_category"] = json!({"I": null});
    let err = LoadedSpacingTableSet::load_str(&enum_map.to_string()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RatedImpulse));
    assert_eq!(err.row_index, Some(0));

    // Duplicate JSON key inside a row is refused rather than keeping the last copy.
    let raw = synthetic_json().to_string();
    let duplicated = raw.replacen("\"factor_ppm\":1123000", "\"factor_ppm\":1123000,\"factor_ppm\":1200000", 1);
    let err = LoadedSpacingTableSet::load_str(&duplicated).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::AltitudeFactors));
    assert_eq!(err.row_index, Some(1));
    assert!(err.to_string().contains("duplicate field"));
}

/// Out-of-range fields and invalid or duplicate provenance fail loading with exact row identity.
#[test]
fn bounds_and_provenance_corruption_name_offending_row() {
    let mut bad_zero_v = synthetic_table_set();
    bad_zero_v.rated_impulse[1].rated_impulse_v = 0;
    let err = LoadedSpacingTableSet::from_table_set(bad_zero_v).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RatedImpulse));
    assert_eq!(err.row_index, Some(1));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RI-2"));

    let mut bad_neg_dist = synthetic_table_set();
    bad_neg_dist.impulse_clearance[3].clearance_nm = -10;
    let err = LoadedSpacingTableSet::from_table_set(bad_neg_dist).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::ImpulseClearance));
    assert_eq!(err.row_index, Some(3));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-IC-4"));

    let mut bad_factor = synthetic_table_set();
    bad_factor.altitude_factors[1].factor_ppm = 999_999;
    let err = LoadedSpacingTableSet::from_table_set(bad_factor).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::AltitudeFactors));
    assert_eq!(err.row_index, Some(1));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-AF-2"));

    let mut bad_ln = synthetic_table_set();
    bad_ln.rationalised_voltages[0].nominal_line_to_neutral_v = Some(999);
    let err = LoadedSpacingTableSet::from_table_set(bad_ln).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(0));

    let mut bad_earth = synthetic_table_set();
    bad_earth.rationalised_voltages[0].rationalised_line_to_earth_v = Some(500);
    let err = LoadedSpacingTableSet::from_table_set(bad_earth).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(0));

    let mut dup_ref = synthetic_table_set();
    dup_ref.steady_state_clearance[2].provenance.row_ref = "SYN-SS-1".to_owned();
    let err = LoadedSpacingTableSet::from_table_set(dup_ref).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::SteadyStateClearance));
    assert_eq!(err.row_index, Some(2));
    assert!(err.to_string().contains("duplicate provenance.row_ref"));

    let mut bad_clause = synthetic_table_set();
    bad_clause.creepage[2].provenance.clause = " padded ".to_owned();
    let err = LoadedSpacingTableSet::from_table_set(bad_clause).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::Creepage));
    assert_eq!(err.row_index, Some(2));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-CR-3"));
}

/// Duplicate logical keys fail loading and identify the conflicting input row index.
#[test]
fn duplicate_logical_keys_are_refused_with_input_row_index() {
    let mut set = synthetic_table_set();
    set.altitude_factors.push(AltitudeFactorRow { altitude_m: 2_750, factor_ppm: 1_199_000, provenance: prov("S.A2", "SYN-AF-DUP") });
    let err = LoadedSpacingTableSet::from_table_set(set).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::AltitudeFactors));
    assert_eq!(err.row_index, Some(3));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-AF-DUP"));
    assert!(err.to_string().contains("duplicate key"));
}

#[test]
fn general_impulse_rows_overlap_both_surfaces_but_distinct_surfaces_are_independent() {
    for (lower, higher, diagnostic) in [(0, 2, "pollution degree"), (0, 1, "homogeneous"), (2, 3, "at 1444 V")] {
        for surface in [SurfaceKind::PrintedWiring, SurfaceKind::Other] {
            for specific in [lower, higher] {
                let mut set = synthetic_table_set();
                let rows = &mut set.impulse_clearance;
                *rows = vec![rows[lower].clone(), rows[higher].clone()];
                rows[usize::from(specific == higher)].surface = Some(surface);
                rows[1].clearance_nm = if higher == 1 { 164_321 } else { 101_234 };
                let err = LoadedSpacingTableSet::from_table_set(set.clone()).unwrap_err();
                assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
                assert_eq!(err.row_index, Some(1));
                assert!(err.to_string().contains(diagnostic));

                set.impulse_clearance[0].surface = Some(SurfaceKind::PrintedWiring);
                set.impulse_clearance[1].surface = Some(SurfaceKind::Other);
                LoadedSpacingTableSet::from_table_set(set).unwrap();
            }
        }
    }
}

#[test]
fn sparse_rows_cannot_drop_when_multiple_inputs_increase() {
    let mut rated = synthetic_table_set();
    rated.rated_impulse.drain(1..3);
    rated.rated_impulse[1].rated_impulse_v = 500;
    let err = LoadedSpacingTableSet::from_table_set(rated).unwrap_err();
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RI-4"));

    let mut impulse = synthetic_table_set();
    impulse.impulse_clearance.truncate(4);
    impulse.impulse_clearance.drain(1..3);
    impulse.impulse_clearance[1].surface = Some(SurfaceKind::Other);
    impulse.impulse_clearance[1].clearance_nm = 101_000;
    let err = LoadedSpacingTableSet::from_table_set(impulse).unwrap_err();
    assert_eq!(err.row_ref.as_deref(), Some("SYN-IC-4"));

    let mut set = synthetic_table_set();
    set.creepage.truncate(3);
    set.creepage.remove(1);
    set.creepage[1].creepage_nm = 123_456;
    set.creepage[1].material_group = Some(MaterialGroup::Two);
    for group in [None, Some(MaterialGroup::One)] {
        set.creepage[0].material_group = group;
        let err = LoadedSpacingTableSet::from_table_set(set.clone()).unwrap_err();
        assert_eq!(err.row_ref.as_deref(), Some("SYN-CR-3"));
    }
    // Opposing changes in severity are incomparable.
    set.creepage[0].material_group = Some(MaterialGroup::ThreeA);
    LoadedSpacingTableSet::from_table_set(set).unwrap();
}

#[test]
fn rms_ties_are_unordered_but_both_rows_constrain_higher_bands() {
    for missing in [0, 1] {
        let mut set = synthetic_table_set();
        set.rationalised_voltages[0].nominal_rms_v = 370;
        set.rationalised_voltages[missing].nominal_line_to_neutral_v = None;
        LoadedSpacingTableSet::from_table_set(set.clone()).unwrap();
        let mut higher = set.rationalised_voltages[1].clone();
        higher.nominal_rms_v = 450;
        higher.nominal_line_to_neutral_v = None;
        higher.provenance = prov("S.3", "SYN-RV-4");
        higher.rationalised_line_to_line_v = 350;
        set.rationalised_voltages.push(higher);
        let err = LoadedSpacingTableSet::from_table_set(set.clone()).unwrap_err();
        assert!(err.to_string().contains("rationalised_line_to_line_v"));
        set.rationalised_voltages[3].rationalised_line_to_line_v = 400;
        set.rationalised_voltages[3].rationalised_line_to_earth_v = Some(210);
        let err = LoadedSpacingTableSet::from_table_set(set).unwrap_err();
        assert!(err.to_string().contains("rationalised_line_to_earth_v"));
    }
}

#[test]
fn earth_voltage_cannot_drop_across_neutral_scopes() {
    for missing in [0, 1] {
        let mut set = synthetic_table_set();
        set.rationalised_voltages[missing].nominal_line_to_neutral_v = None;
        LoadedSpacingTableSet::from_table_set(set.clone()).unwrap();
        set.rationalised_voltages[1].rationalised_line_to_earth_v = Some(109);
        let err = LoadedSpacingTableSet::from_table_set(set).unwrap_err();
        assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
        assert_eq!(err.row_index, Some(1));
        assert!(err.to_string().contains("rationalised_line_to_earth_v"));
    }
}

/// Monotonicity and cross-column invariants catch corrupted values across all six tables.
#[test]
fn monotonicity_and_cross_column_invariants_reject_corrupted_rows() {
    // 1. rated_impulse drops with rising voltage band.
    let mut ri_drop = synthetic_table_set();
    ri_drop.rated_impulse[2].rated_impulse_v = 500;
    let err = LoadedSpacingTableSet::from_table_set(ri_drop).unwrap_err();
    assert_eq!(err.table, Some(TableKind::RatedImpulse));
    assert_eq!(err.row_index, Some(2));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RI-3"));

    // 1b. rated_impulse drops with rising OVC at the same voltage band.
    let mut ri_ovc = synthetic_table_set();
    ri_ovc.rated_impulse[1].rated_impulse_v = 700;
    let err = LoadedSpacingTableSet::from_table_set(ri_ovc).unwrap_err();
    assert_eq!(err.table, Some(TableKind::RatedImpulse));
    assert_eq!(err.row_index, Some(1));

    // 2. impulse_clearance drops with rising impulse voltage.
    let mut ic_drop = synthetic_table_set();
    ic_drop.impulse_clearance[3].clearance_nm = 200_000;
    let err = LoadedSpacingTableSet::from_table_set(ic_drop).unwrap_err();
    assert_eq!(err.table, Some(TableKind::ImpulseClearance));
    assert_eq!(err.row_index, Some(3));

    // 2b. impulse_clearance homogeneous exceeds inhomogeneous at the same impulse voltage.
    let mut ic_field = synthetic_table_set();
    ic_field.impulse_clearance[1].clearance_nm = 150_000;
    let err = LoadedSpacingTableSet::from_table_set(ic_field).unwrap_err();
    assert_eq!(err.table, Some(TableKind::ImpulseClearance));
    assert_eq!(err.row_index, Some(1));
    assert!(err.to_string().contains("homogeneous"));

    // 2c. impulse_clearance drops with higher pollution degree.
    let mut ic_pd = synthetic_table_set();
    ic_pd.impulse_clearance[2].clearance_nm = 100_000;
    let err = LoadedSpacingTableSet::from_table_set(ic_pd).unwrap_err();
    assert_eq!(err.table, Some(TableKind::ImpulseClearance));
    assert_eq!(err.row_index, Some(2));

    // 3a. rationalised_voltages drops even across an interleaved None L-N row.
    let mut rv_drop = synthetic_table_set();
    rv_drop.rationalised_voltages.push(RationalisedVoltageRow {
        system: SupplySystem::ThreePhaseFourWire,
        nominal_rms_v: 290,
        nominal_line_to_neutral_v: None,
        rationalised_line_to_line_v: 310,
        rationalised_line_to_earth_v: None,
        provenance: prov("S.3", "SYN-RV-MID"),
    });
    rv_drop.rationalised_voltages[1].rationalised_line_to_line_v = 200;
    rv_drop.rationalised_voltages[1].rationalised_line_to_earth_v = Some(100);
    let err = LoadedSpacingTableSet::from_table_set(rv_drop).unwrap_err();
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(1));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RV-2"));

    // 3b. rationalised_line_to_earth_v drop across an interleaved earth=None row is refused.
    let mut rv_earth_gap = synthetic_table_set();
    rv_earth_gap.rationalised_voltages = vec![
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 205,
            nominal_line_to_neutral_v: Some(117),
            rationalised_line_to_line_v: 223,
            rationalised_line_to_earth_v: Some(149),
            provenance: prov("S.3", "SYN-RV-G1"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 305,
            nominal_line_to_neutral_v: Some(171),
            rationalised_line_to_line_v: 327,
            rationalised_line_to_earth_v: None,
            provenance: prov("S.3", "SYN-RV-G2"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 405,
            nominal_line_to_neutral_v: Some(231),
            rationalised_line_to_line_v: 429,
            rationalised_line_to_earth_v: Some(109),
            provenance: prov("S.3", "SYN-RV-G3"),
        },
    ];
    let err = LoadedSpacingTableSet::from_table_set(rv_earth_gap).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(2));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RV-G3"));
    assert!(err.to_string().contains("rationalised_line_to_earth_v"));

    // 3c. rationalised_line_to_earth_v drop when L-N is non-monotonic in RMS order is refused.
    let mut rv_earth_ln_order = synthetic_table_set();
    rv_earth_ln_order.rationalised_voltages = vec![
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 205,
            nominal_line_to_neutral_v: Some(121),
            rationalised_line_to_line_v: 223,
            rationalised_line_to_earth_v: Some(151),
            provenance: prov("S.3", "SYN-RV-L1"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 255,
            nominal_line_to_neutral_v: Some(103),
            rationalised_line_to_line_v: 277,
            rationalised_line_to_earth_v: Some(113),
            provenance: prov("S.3", "SYN-RV-L2"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 305,
            nominal_line_to_neutral_v: Some(143),
            rationalised_line_to_line_v: 329,
            rationalised_line_to_earth_v: Some(131),
            provenance: prov("S.3", "SYN-RV-L3"),
        },
    ];
    let err = LoadedSpacingTableSet::from_table_set(rv_earth_ln_order).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(2));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RV-L3"));
    assert!(err.to_string().contains("rationalised_line_to_earth_v"));

    // 3d. rationalised_line_to_earth_v drop on rows with nominal_line_to_neutral_v=None is refused.
    let mut rv_earth_no_ln = synthetic_table_set();
    rv_earth_no_ln.rationalised_voltages = vec![
        RationalisedVoltageRow {
            system: SupplySystem::SinglePhaseTwoWire,
            nominal_rms_v: 205,
            nominal_line_to_neutral_v: None,
            rationalised_line_to_line_v: 223,
            rationalised_line_to_earth_v: Some(151),
            provenance: prov("S.3", "SYN-RV-N1"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::SinglePhaseTwoWire,
            nominal_rms_v: 305,
            nominal_line_to_neutral_v: None,
            rationalised_line_to_line_v: 327,
            rationalised_line_to_earth_v: None,
            provenance: prov("S.3", "SYN-RV-N2"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::SinglePhaseTwoWire,
            nominal_rms_v: 405,
            nominal_line_to_neutral_v: None,
            rationalised_line_to_line_v: 429,
            rationalised_line_to_earth_v: Some(109),
            provenance: prov("S.3", "SYN-RV-N3"),
        },
    ];
    let err = LoadedSpacingTableSet::from_table_set(rv_earth_no_ln).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(2));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RV-N3"));
    assert!(err.to_string().contains("rationalised_line_to_earth_v"));

    // 3e. rationalised_line_to_line_v drop across Some/None nominal_line_to_neutral_v rows is refused.
    let mut rv_ll_mixed_ln = synthetic_table_set();
    rv_ll_mixed_ln.rationalised_voltages = vec![
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 205,
            nominal_line_to_neutral_v: Some(117),
            rationalised_line_to_line_v: 253,
            rationalised_line_to_earth_v: Some(149),
            provenance: prov("S.3", "SYN-RV-M1"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 405,
            nominal_line_to_neutral_v: None,
            rationalised_line_to_line_v: 109,
            rationalised_line_to_earth_v: None,
            provenance: prov("S.3", "SYN-RV-M2"),
        },
    ];
    let err = LoadedSpacingTableSet::from_table_set(rv_ll_mixed_ln).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
    assert_eq!(err.table, Some(TableKind::RationalisedVoltages));
    assert_eq!(err.row_index, Some(1));
    assert_eq!(err.row_ref.as_deref(), Some("SYN-RV-M2"));
    assert!(err.to_string().contains("rationalised_line_to_line_v"));

    // 3f. monotonic rationalised_voltages with interleaved earth=None and ln=None+earth=Some rows are accepted.
    let mut rv_valid_mixed = synthetic_table_set();
    rv_valid_mixed.rationalised_voltages = vec![
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 205,
            nominal_line_to_neutral_v: Some(117),
            rationalised_line_to_line_v: 223,
            rationalised_line_to_earth_v: Some(149),
            provenance: prov("S.3", "SYN-RV-V1"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 305,
            nominal_line_to_neutral_v: Some(171),
            rationalised_line_to_line_v: 327,
            rationalised_line_to_earth_v: None,
            provenance: prov("S.3", "SYN-RV-V2"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::ThreePhaseFourWire,
            nominal_rms_v: 405,
            nominal_line_to_neutral_v: Some(231),
            rationalised_line_to_line_v: 429,
            rationalised_line_to_earth_v: Some(189),
            provenance: prov("S.3", "SYN-RV-V3"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::SinglePhaseTwoWire,
            nominal_rms_v: 205,
            nominal_line_to_neutral_v: None,
            rationalised_line_to_line_v: 223,
            rationalised_line_to_earth_v: Some(151),
            provenance: prov("S.3", "SYN-RV-V4"),
        },
        RationalisedVoltageRow {
            system: SupplySystem::SinglePhaseTwoWire,
            nominal_rms_v: 405,
            nominal_line_to_neutral_v: None,
            rationalised_line_to_line_v: 429,
            rationalised_line_to_earth_v: Some(191),
            provenance: prov("S.3", "SYN-RV-V5"),
        },
    ];
    LoadedSpacingTableSet::from_table_set(rv_valid_mixed).unwrap();

    // 4a. creepage `other` surface without material_group is refused.
    let mut cr_other = synthetic_table_set();
    cr_other.creepage[3].material_group = None;
    let err = LoadedSpacingTableSet::from_table_set(cr_other).unwrap_err();
    assert_eq!(err.table, Some(TableKind::Creepage));
    assert_eq!(err.row_index, Some(3));
    assert!(err.to_string().contains("require a material_group"));

    // 4b. creepage mixing omitted and explicit material_group for (printed_wiring, PD2).
    let mut cr_mix = synthetic_table_set();
    cr_mix.creepage.push(CreepageRow {
        rms_v: 333,
        pollution_degree: PollutionDegree::Two,
        surface: SurfaceKind::PrintedWiring,
        material_group: Some(MaterialGroup::One),
        creepage_nm: 1_500_000,
        provenance: prov("S.4", "SYN-CR-MIX"),
    });
    let err = LoadedSpacingTableSet::from_table_set(cr_mix).unwrap_err();
    assert_eq!(err.table, Some(TableKind::Creepage));
    assert_eq!(err.row_index, Some(5));
    assert!(err.to_string().contains("mixes omitted and explicit material_group"));

    // 4c. creepage drops as material group worsens (I -> IIIb).
    let mut cr_group = synthetic_table_set();
    cr_group.creepage[4].creepage_nm = 900_000;
    let err = LoadedSpacingTableSet::from_table_set(cr_group).unwrap_err();
    assert_eq!(err.table, Some(TableKind::Creepage));
    assert_eq!(err.row_index, Some(4));

    // 5. steady_state_clearance homogeneous exceeds inhomogeneous.
    let mut ss_field = synthetic_table_set();
    ss_field.steady_state_clearance[1].clearance_nm = 200_000;
    let err = LoadedSpacingTableSet::from_table_set(ss_field).unwrap_err();
    assert_eq!(err.table, Some(TableKind::SteadyStateClearance));
    assert_eq!(err.row_index, Some(1));

    // 6. altitude_factors drops as altitude rises.
    let mut af_drop = synthetic_table_set();
    af_drop.altitude_factors[2].factor_ppm = 1_050_000;
    let err = LoadedSpacingTableSet::from_table_set(af_drop).unwrap_err();
    assert_eq!(err.table, Some(TableKind::AltitudeFactors));
    assert_eq!(err.row_index, Some(2));
}

/// Serde's positional representation of a struct is not part of the file format.
#[test]
fn named_objects_cannot_be_replaced_by_arrays() {
    let doc = synthetic_json();
    let envelope = json!([doc["format"], doc["metadata"], [], [], [], [], [], doc["altitude_factors"]]);
    let mut metadata = doc.clone();
    let m = &doc["metadata"];
    metadata["metadata"] = json!([
        m["id"],
        m["standard"],
        m["edition"],
        m["table_version"],
        m["synthetic"],
        m["max_frequency_hz"],
        m["reference_altitude_m"],
        m["source"]
    ]);
    let mut source = doc.clone();
    source["metadata"]["source"] = json!(["synthetic document", "revision", "locator"]);
    for invalid in [envelope, metadata, source] {
        let err = LoadedSpacingTableSet::load_str(&invalid.to_string()).unwrap_err();
        assert_eq!(err.kind, TableLoadErrorKind::Syntax);
    }

    let mut row = doc.clone();
    row["altitude_factors"][1] = json!([2750, 1123000, doc["altitude_factors"][1]["provenance"]]);
    let mut provenance = doc;
    provenance["altitude_factors"][1]["provenance"] = json!(["S.A2", "SYN-AF-2", "synthetic"]);
    for invalid in [row, provenance] {
        let err = LoadedSpacingTableSet::load_str(&invalid.to_string()).unwrap_err();
        assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
        assert_eq!(err.table, Some(TableKind::AltitudeFactors));
        assert_eq!(err.row_index, Some(1));
    }
}

/// A group-independent degree must be compared with each applicable explicit group.
#[test]
fn pollution_order_spans_material_scope_changes() {
    for group in [MaterialGroup::One, MaterialGroup::Two, MaterialGroup::ThreeA, MaterialGroup::ThreeB] {
        for specific in [0, 1] {
            let mut set = synthetic_table_set();
            set.creepage.truncate(2);
            set.creepage[specific].material_group = Some(group);
            set.creepage.reverse();
            LoadedSpacingTableSet::from_table_set(set.clone()).unwrap();
            set.creepage[0].creepage_nm = 320_000;
            let err = LoadedSpacingTableSet::from_table_set(set).unwrap_err();
            assert_eq!(err.kind, TableLoadErrorKind::CorruptedRow);
            assert_eq!(err.table, Some(TableKind::Creepage));
            assert_eq!(err.row_index, Some(0));
            assert_eq!(err.row_ref.as_deref(), Some("SYN-CR-2"));
            assert!(err.to_string().contains("SYN-CR-1"));
        }
    }
}

/// Top-level envelope limits, format header, metadata, empty table sets and row limits are enforced.
#[test]
fn envelope_metadata_and_bounds_are_enforced() {
    // Oversized input payload rejected before JSON parsing.
    let oversized = vec![b' '; MAX_TABLE_BYTES + 1];
    let err = LoadedSpacingTableSet::load_bytes(&oversized).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::SizeLimitExceeded);

    // Invalid UTF-8 rejected.
    let err = LoadedSpacingTableSet::load_bytes(&[0xff, 0xfe]).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::Syntax);

    // Unsupported format header.
    let mut wrong_format = synthetic_table_set();
    wrong_format.format = "pcbcraft-spacing-table/99".to_owned();
    let err = LoadedSpacingTableSet::from_table_set(wrong_format).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::UnsupportedFormat);

    // Zero table_version.
    let mut zero_version = synthetic_table_set();
    zero_version.metadata.table_version = 0;
    let err = LoadedSpacingTableSet::from_table_set(zero_version).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::InvalidMetadata);

    // Invalid max_frequency_hz.
    let mut zero_freq = synthetic_table_set();
    zero_freq.metadata.max_frequency_hz = Some(0);
    let err = LoadedSpacingTableSet::from_table_set(zero_freq).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::InvalidMetadata);

    // Empty table set.
    let mut empty = synthetic_table_set();
    empty.rated_impulse.clear();
    empty.impulse_clearance.clear();
    empty.rationalised_voltages.clear();
    empty.creepage.clear();
    empty.steady_state_clearance.clear();
    empty.altitude_factors.clear();
    let err = LoadedSpacingTableSet::from_table_set(empty).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::EmptyTableSet);

    // Explicit null for a table array is refused at envelope level.
    let mut null_table = synthetic_json();
    null_table["creepage"] = Value::Null;
    let err = LoadedSpacingTableSet::load_str(&null_table.to_string()).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::Syntax);

    // Row limit exceeded.
    let mut too_many = synthetic_table_set();
    too_many.altitude_factors = (0..=MAX_ROWS_PER_TABLE)
        .map(|i| AltitudeFactorRow {
            altitude_m: i as u32 * 10,
            factor_ppm: MIN_ALTITUDE_FACTOR_PPM + i as u32 * 100,
            provenance: prov("S.A2", &format!("SYN-AF-{i}")),
        })
        .collect();
    let err = LoadedSpacingTableSet::from_table_set(too_many).unwrap_err();
    assert_eq!(err.kind, TableLoadErrorKind::RowLimitExceeded);
    assert_eq!(err.table, Some(TableKind::AltitudeFactors));
}
