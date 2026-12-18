//! Portable fabrication profile schema, unit validation and round-trip tests.
use super::*;
use crate::{INITIALIZE_BOARD_SETUP, Session};
use serde_json::{Value, json};

/// Build a validated 4-layer board setup with one embedded pinned material for synthetic profiles.
fn synthetic_four_layer_setup() -> BoardSetup {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": session.revision()})).unwrap();
    let base = session.project().unwrap().board_setup().unwrap().clone();
    let mut value = serde_json::to_value(&base).unwrap();
    let material_id = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
    let material = json!({
        "id": material_id,
        "revision": 1,
        "name": "Synthetic FR-4 Core",
        "family": "FR-4",
        "source": {
            "document": "Synthetic Laminate Datasheet",
            "revision": "Rev A",
            "locator": "https://example.invalid/materials/synthetic-fr4"
        }
    });
    match value["materials"].as_array_mut() {
        Some(materials) => materials.push(material),
        None => value["materials"] = json!([material]),
    }
    value["stackup"]["strata"][1]["construction"] = json!({
        "kind": "core",
        "material": {"id": material_id, "revision": 1},
        "glass_construction": "2x7628"
    });
    value["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    serde_json::from_value(value).unwrap()
}

/// Build a full synthetic fabrication profile JSON fixture covering every supported group.
fn full_synthetic_profile_json() -> Value {
    let setup = synthetic_four_layer_setup();
    json!({
        "format": CURRENT_FORMAT,
        "id": Uuid::from_u128(0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_0001),
        "revision": 2,
        "name": "Synthetic 4-Layer Standard Process",
        "fabricator": "Synthetic Fab Co",
        "process": "4-layer standard HDI",
        "version_date": "2026-11-26",
        "provenance": {
            "document": "Synthetic Process Capability Table",
            "revision": "2026.4",
            "locator": "https://example.invalid/capabilities/4l-standard"
        },
        "units": {
            "length": "nm",
            "ratio": "1"
        },
        "constraints": {
            "copper": {
                "min_trace_width_nm": 100_000,
                "min_copper_spacing_nm": 100_000,
                "copper_to_edge_clearance_nm": 300_000
            },
            "holes": {
                "min_finished_plated_hole_nm": 200_000,
                "min_tool_drill_plated_nm": 250_000,
                "min_finished_unplated_hole_nm": 500_000,
                "min_tool_drill_unplated_nm": 500_000,
                "min_via_land_diameter_nm": 450_000,
                "min_annular_ring_nm": 100_000,
                "min_hole_to_hole_clearance_nm": 250_000
            },
            "via_capabilities": {
                "through": {
                    "supported": true,
                    "min_drill_nm": 250_000,
                    "min_finished_hole_nm": 200_000,
                    "min_land_diameter_nm": 450_000,
                    "min_annular_ring_nm": 100_000,
                    "max_aspect_ratio": "8"
                },
                "blind_buried": {
                    "supported": true,
                    "permitted_spans": [
                        {"start_copper_index": 1, "end_copper_index": 2},
                        {"start_copper_index": 2, "end_copper_index": 3}
                    ],
                    "min_drill_nm": 150_000,
                    "min_finished_hole_nm": 120_000,
                    "min_land_diameter_nm": 350_000,
                    "min_annular_ring_nm": 75_000,
                    "max_aspect_ratio": "6.5",
                    "stacked": "restricted",
                    "staggered": "allowed"
                },
                "microvia": {
                    "supported": true,
                    "permitted_spans": [
                        {"start_copper_index": 1, "end_copper_index": 2},
                        {"start_copper_index": 3, "end_copper_index": 4}
                    ],
                    "min_diameter_nm": 100_000,
                    "max_diameter_nm": 150_000,
                    "min_land_diameter_nm": 250_000,
                    "min_annular_ring_nm": 50_000,
                    "max_aspect_ratio": "0.75",
                    "stacked": "prohibited",
                    "staggered": "allowed",
                    "max_stacked_levels": 1
                }
            },
            "silkscreen": {
                "min_text_height_nm": 800_000,
                "min_stroke_width_nm": 150_000,
                "min_pad_or_mask_clearance_nm": 150_000
            }
        },
        "offered_stackups": [
            {
                "id": Uuid::from_u128(0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_0010),
                "name": "4L 1.6 mm Standard FR-4",
                "min_finished_thickness_nm": 1_440_000,
                "max_finished_thickness_nm": 1_760_000,
                "setup": setup
            }
        ]
    })
}

/// Serialize a JSON fixture in canonical pretty format with a trailing newline.
fn canonical_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).unwrap();
    bytes.push(b'\n');
    bytes
}

/// Assert that decoding `value` fails with a diagnostic containing `expected`.
fn assert_decode_err_contains(value: &Value, expected: &str) {
    let error = FabricationProfile::decode(&canonical_bytes(value)).unwrap_err();
    assert!(error.contains(expected), "expected error containing {expected:?}, got {error:?}");
}

/// A synthetic profile JSON imports, validates canonical units and exports identically.
#[test]
fn synthetic_profile_imports_validates_units_and_exports_identically() {
    let raw = full_synthetic_profile_json();
    let input = canonical_bytes(&raw);
    let profile = FabricationProfile::decode(&input).unwrap();
    assert_eq!(profile.format(), CURRENT_FORMAT);
    assert_eq!(profile.revision, 2);
    assert_eq!(profile.units, CanonicalUnits::default());
    assert_eq!(profile.constraints.copper.unwrap().min_trace_width_nm, Some(100_000));
    assert_eq!(profile.constraints.holes.unwrap().min_finished_plated_hole_nm, Some(200_000));
    assert_eq!(profile.constraints.via_capabilities.as_ref().unwrap().microvia.as_ref().unwrap().max_aspect_ratio.as_deref(), Some("0.75"));
    assert_eq!(profile.offered_stackups.len(), 1);
    let exported = profile.encode().unwrap();
    let reimported = FabricationProfile::decode(&exported).unwrap();
    assert_eq!(reimported, profile);
    assert_eq!(reimported.encode().unwrap(), exported);

    // A hand-authored canonical JSON document also imports and re-exports byte-for-byte identically.
    let literal = concat!(
        "{\n",
        "  \"format\": \"pcbcraft-fabrication-profile/1\",\n",
        "  \"id\": \"aaaabbbb-cccc-dddd-eeee-ffff00000002\",\n",
        "  \"revision\": 1,\n",
        "  \"name\": \"Synthetic Canonical Literal\",\n",
        "  \"version_date\": \"2026-11-26\",\n",
        "  \"provenance\": {\n",
        "    \"document\": \"Synthetic Capability Spec\"\n",
        "  },\n",
        "  \"units\": {\n",
        "    \"length\": \"nm\",\n",
        "    \"ratio\": \"1\"\n",
        "  },\n",
        "  \"constraints\": {\n",
        "    \"copper\": {\n",
        "      \"min_trace_width_nm\": 127000,\n",
        "      \"min_copper_spacing_nm\": 127000,\n",
        "      \"copper_to_edge_clearance_nm\": 254000\n",
        "    }\n",
        "  }\n",
        "}\n"
    );
    let decoded_literal = FabricationProfile::decode(literal.as_bytes()).unwrap();
    assert_eq!(decoded_literal.encode().unwrap(), literal.as_bytes());
}

/// Programmatic construction keeps unset fields omitted while preserving explicit zero clearances.
#[test]
fn constructor_and_minimal_profile_preserve_zero_vs_unset_distinction() {
    let constraints = ProfileConstraints {
        copper: Some(CopperConstraints { min_trace_width_nm: None, min_copper_spacing_nm: None, copper_to_edge_clearance_nm: Some(0) }),
        holes: Some(HoleConstraints { min_annular_ring_nm: Some(0), ..HoleConstraints::default() }),
        via_capabilities: None,
        silkscreen: Some(SilkscreenConstraints { min_text_height_nm: None, min_stroke_width_nm: None, min_pad_or_mask_clearance_nm: Some(0) }),
    };
    let profile = FabricationProfile::new(
        "Minimal Zero-Clearance".into(),
        "2026-11-26".into(),
        Source { document: "Synthetic Spec".into(), revision: None, locator: None },
        constraints,
        Vec::new(),
    )
    .unwrap();
    let bytes = profile.encode().unwrap();
    let decoded = FabricationProfile::decode(&bytes).unwrap();
    assert_eq!(decoded, profile);
    let json_value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json_value["constraints"]["copper"]["copper_to_edge_clearance_nm"], json!(0));
    assert!(json_value["constraints"]["copper"].get("min_trace_width_nm").is_none());
    assert_eq!(json_value["constraints"]["holes"]["min_annular_ring_nm"], json!(0));
    assert_eq!(json_value["constraints"]["silkscreen"]["min_pad_or_mask_clearance_nm"], json!(0));
    assert!(json_value["constraints"].get("via_capabilities").is_none());
    assert!(json_value.get("offered_stackups").is_none());
}

/// Non-canonical profile units are refused, and explicit-unit length parsing enforces exact conversions.
#[test]
fn unit_validation_rejects_noncanonical_units_and_parses_explicit_lengths() {
    let base = full_synthetic_profile_json();
    for bad_length in ["mm", "mil", "in", "um", "m", ""] {
        let mut candidate = base.clone();
        candidate["units"]["length"] = json!(bad_length);
        assert_decode_err_contains(&candidate, "Unsupported length unit");
    }
    for bad_ratio in ["%", "ratio", "nm", "mm", ""] {
        let mut candidate = base.clone();
        candidate["units"]["ratio"] = json!(bad_ratio);
        assert_decode_err_contains(&candidate, "Unsupported ratio unit");
    }
    assert_eq!(parse_profile_length("1 mil").unwrap(), 25_400);
    assert_eq!(parse_profile_length("100 mil").unwrap(), 2_540_000);
    assert_eq!(parse_profile_length("2.54 mm").unwrap(), 2_540_000);
    assert_eq!(parse_profile_length("100 um").unwrap(), 100_000);
    assert_eq!(parse_profile_length("100.0005 um").unwrap(), 100_001);
    assert_eq!(parse_profile_length("100.0004 um").unwrap(), 100_000);
    assert_eq!(parse_profile_length("100 µm").unwrap(), 100_000);
    assert_eq!(parse_profile_length("100000 nm").unwrap(), 100_000);
    assert_eq!(parse_profile_length("1000000000000 nm").unwrap(), MAX_LENGTH_NM);
    assert_eq!(parse_profile_length("0.004 in").unwrap(), 101_600);
    assert_eq!(parse_profile_length("0.004\"").unwrap(), 101_600);
    assert_eq!(parse_profile_length("-0 nm").unwrap(), 0);
    assert!(parse_profile_length("0.1").unwrap_err().contains("explicit unit"));
    assert!(parse_profile_length("5 cm").unwrap_err().contains("Unknown length unit"));
    assert!(parse_profile_length("   ").unwrap_err().contains("explicit unit"));
    assert!(parse_profile_length("um").unwrap_err().contains("Enter a number"));
    assert!(parse_profile_length("1.2.3 um").unwrap_err().contains("valid decimal number"));
    assert!(parse_profile_length("1000000000001 nm").unwrap_err().contains("supported nanometre range"));
}

/// Equivalent explicit units round identically just below, at and just above a half-nm tie.
/// Include the old binary64 millimetre failure, negative ties, non-power-of-ten scales and range edges.
#[test]
fn explicit_length_units_share_exact_half_nanometre_rounding() {
    for (inputs, expected) in [
        (["124.499 nm", "0.124499 um", "0.000124499 mm"], 124),
        (["124.5 nm", "0.1245 um", "0.0001245 mm"], 125),
        (["124.501 nm", "0.124501 um", "0.000124501 mm"], 125),
        (["-124.5 nm", "-0.1245 μm", "-0.0001245 mm"], -125),
        (["63.4746 nm", ".002499 mil", ".000002499 in"], 63),
        (["+63.5 nm", ".0025 THOU", ".0000025\""], 64),
        (["63.5254 nm", ".002501 mils", ".000002501 in"], 64),
        (["-63.5 nm", "-.0025 th", "-.0000025 in"], -64),
    ] {
        for text in inputs {
            assert_eq!(parse_profile_length(text), Ok(expected), "{text}");
        }
    }
    assert_eq!(parse_profile_length(".002499999999999999999999999999999999999999999999 mil"), Ok(63));
    assert_eq!(parse_profile_length(".002500000000000000000000000000000000000000000001 mil"), Ok(64));
    assert_eq!(parse_profile_length("1000000.000000499999 mm"), Ok(MAX_LENGTH_NM));
    assert_eq!(parse_profile_length("-1000000.000000499999 mm"), Ok(-MAX_LENGTH_NM));
    for text in ["1000000.0000005 mm", "-1000000.0000005 mm", "9223372036854775807 in"] {
        assert!(parse_profile_length(text).unwrap_err().contains("supported nanometre range"), "{text}");
    }
}

/// Format version, identity, calendar dates, payload bounds, strict types and duplicate keys are enforced.
#[test]
fn identity_format_dates_size_and_duplicate_keys_are_enforced() {
    let base = full_synthetic_profile_json();
    let mut bad_format = base.clone();
    bad_format["format"] = json!("pcbcraft-fabrication-profile/2");
    assert_decode_err_contains(&bad_format, "Unsupported or invalid fabrication profile identity or format version");

    let mut nil_id = base.clone();
    nil_id["id"] = json!(Uuid::nil());
    assert_decode_err_contains(&nil_id, "Unsupported or invalid fabrication profile identity or format version");

    let mut zero_rev = base.clone();
    zero_rev["revision"] = json!(0);
    assert_decode_err_contains(&zero_rev, "Unsupported or invalid fabrication profile identity or format version");

    for bad_name in ["", " Leading", "Trailing ", "Line\nBreak", &"A".repeat(81)] {
        let mut candidate = base.clone();
        candidate["name"] = json!(bad_name);
        assert_decode_err_contains(&candidate, "Profile name requires 1 to 80 characters");
    }

    for valid_date in ["1900-01-01", "2000-02-29", "2024-02-29", "2026-11-26", "9999-12-31"] {
        let mut candidate = base.clone();
        candidate["version_date"] = json!(valid_date);
        assert!(FabricationProfile::decode(&canonical_bytes(&candidate)).is_ok(), "date={valid_date}");
    }
    for (bad_date, expected) in [
        ("1899-12-31", "from 1900-01-01 onward"),
        ("1900-02-29", "invalid calendar day"),
        ("2025-02-29", "invalid calendar day"),
        ("2026-00-10", "from 1900-01-01 onward"),
        ("2026-13-01", "from 1900-01-01 onward"),
        ("2026-04-31", "invalid calendar day"),
        ("2026-11-00", "invalid calendar day"),
        ("2026-1-5", "YYYY-MM-DD format"),
        ("2026/11/26", "YYYY-MM-DD format"),
    ] {
        let mut candidate = base.clone();
        candidate["version_date"] = json!(bad_date);
        assert_decode_err_contains(&candidate, expected);
    }

    let mut unknown_field = base.clone();
    unknown_field["executable_rule"] = json!("deny");
    assert_decode_err_contains(&unknown_field, "unknown field `executable_rule`");

    let mut explicit_null = base.clone();
    explicit_null["fabricator"] = Value::Null;
    assert_decode_err_contains(&explicit_null, "invalid type: null");

    let oversized = FabricationProfile::decode(&vec![b' '; MAX_PROFILE_BYTES + 1]).unwrap_err();
    assert!(oversized.contains("exceeds 1 MiB"), "{oversized}");

    let canonical_text = String::from_utf8(FabricationProfile::decode(&canonical_bytes(&base)).unwrap().encode().unwrap()).unwrap();
    let float_spelling = canonical_text.replacen("\"min_trace_width_nm\": 100000", "\"min_trace_width_nm\": 100000.0", 1);
    assert_ne!(float_spelling, canonical_text);
    let float_err = FabricationProfile::decode(float_spelling.as_bytes()).unwrap_err();
    assert!(float_err.contains("invalid type: floating point"), "{float_err}");
    let exp_spelling = canonical_text.replacen("\"min_trace_width_nm\": 100000", "\"min_trace_width_nm\": 1e5", 1);
    assert_ne!(exp_spelling, canonical_text);
    let exp_err = FabricationProfile::decode(exp_spelling.as_bytes()).unwrap_err();
    assert!(exp_err.contains("invalid type: floating point"), "{exp_err}");

    let dup_top = canonical_text.replacen("\"revision\": 2,", "\"revision\": 2,\n  \"revision\": 3,", 1);
    assert_ne!(dup_top, canonical_text);
    assert!(FabricationProfile::decode(dup_top.as_bytes()).unwrap_err().contains("Duplicate JSON key"));
    let dup_nested = canonical_text.replacen(
        "\"min_copper_spacing_nm\": 100000,",
        "\"min_copper_spacing_nm\": 100000,\n      \"min_copper_spacing_nm\": 200000,",
        1,
    );
    assert_ne!(dup_nested, canonical_text);
    assert!(FabricationProfile::decode(dup_nested.as_bytes()).unwrap_err().contains("Duplicate JSON key"));
}

/// Offline provenance rejects machine-local paths, relative paths, embedded credentials and
/// query-string URLs everywhere in the profile, while preserving plain HTTPS and non-path citations.
#[test]
fn provenance_rejects_local_paths_and_embedded_credentials() {
    let base = full_synthetic_profile_json();
    for (bad_locator, expected) in [
        ("file:///etc/fab-profile.json", "machine-local file path"),
        ("FILE://localhost/spec.pdf", "machine-local file path"),
        ("/home/designer/specs/fab.pdf", "machine-local file path"),
        ("~", "machine-local file path"),
        ("~/specs/fab.pdf", "machine-local file path"),
        ("~\\specs\\fab.pdf", "machine-local file path"),
        (".", "machine-local file path"),
        ("..", "machine-local file path"),
        ("./specs/fab.pdf", "machine-local file path"),
        (".\\specs\\fab.pdf", "machine-local file path"),
        ("../specs/fab.pdf", "machine-local file path"),
        ("..\\specs\\fab.pdf", "machine-local file path"),
        ("C:\\specs\\fab.pdf", "machine-local file path"),
        ("D:/specs/fab.pdf", "machine-local file path"),
        ("C:specs\\fab.pdf", "machine-local file path"),
        ("c:specs/fab.pdf", "machine-local file path"),
        ("C:", "machine-local file path"),
        ("\\\\server\\share\\fab.pdf", "machine-local file path"),
        ("https://user:secret@example.invalid/fab.pdf", "embedded credentials"),
        ("https://token@example.invalid/fab.pdf", "embedded credentials"),
        ("https://example.invalid/fab.pdf?token=secret", "query parameters; use a stable citation URL"),
        ("https://example.invalid/fab.pdf?X-Amz-Signature=abc&X-Amz-Expires=3600", "query parameters; use a stable citation URL"),
        ("https://example.invalid/fab.pdf?sig=1#page=2", "query parameters; use a stable citation URL"),
        ("https://example.invalid/fab.pdf#page=2?token=secret", "query parameters; use a stable citation URL"),
    ] {
        let mut top = base.clone();
        top["provenance"]["locator"] = json!(bad_locator);
        assert_decode_err_contains(&top, expected);

        let mut mat = base.clone();
        mat["offered_stackups"][0]["setup"]["materials"][0]["source"]["locator"] = json!(bad_locator);
        assert_decode_err_contains(&mat, expected);
    }

    for valid_locator in [
        "https://example.invalid/capabilities/4l-standard",
        "https://example.invalid/capabilities/4l-standard#table-2",
        "IPC-4101/21",
        "Table 3.2, p. 14",
        "doi:10.1234/example.spec",
    ] {
        let mut top = base.clone();
        top["provenance"]["locator"] = json!(valid_locator);
        assert!(FabricationProfile::decode(&canonical_bytes(&top)).is_ok(), "profile locator={valid_locator}");

        let mut mat = base.clone();
        mat["offered_stackups"][0]["setup"]["materials"][0]["source"]["locator"] = json!(valid_locator);
        assert!(FabricationProfile::decode(&canonical_bytes(&mat)).is_ok(), "material locator={valid_locator}");
    }
}

/// One synthetic report of every nested material report kind, each with its own portable source.
fn synthetic_material_reports() -> Value {
    let source = |document: &str| json!({"document": document, "revision": "A", "locator": "https://example.invalid/reports/synthetic"});
    json!({
        "tg": [{"temperature_milli_c": 150_000, "method": "dsc", "basis": "typical", "source": source("Synthetic Tg report")}],
        "dielectric": [{"dk_millionths": 4_200_000, "frequency_hz": 1_000_000_000, "basis": "typical", "source": source("Synthetic dielectric report")}],
        "thermal_conductivity": [{"conductivity_mw_per_m_k": 1000, "axis": "z", "basis": "typical", "source": source("Synthetic thermal report")}],
        "cte": [{"cte_ppb_per_k": 50_000, "axis": "z", "basis": "typical", "source": source("Synthetic expansion report")}],
        "dielectric_strength": [{
            "breakdown_v": 40_000,
            "specimen_thickness_nm": 1_000_000,
            "basis": "minimum",
            "source": source("Synthetic breakdown report")
        }],
        "cti": [{"material_group": "IIIa", "basis": "minimum", "source": source("Synthetic tracking report")}]
    })
}

/// The portable provenance policy also covers the source of every nested material property
/// report (Tg, dielectric, thermal conductivity, CTE, dielectric strength and CTI) embedded in an
/// offered stackup. Locators are synthetic strings only; nothing is read or fetched.
#[test]
fn nested_material_report_sources_reject_local_paths_and_embedded_credentials() {
    let mut base = full_synthetic_profile_json();
    for (field, reports) in synthetic_material_reports().as_object().unwrap() {
        base["offered_stackups"][0]["setup"]["materials"][0][field] = reports.clone();
    }
    let profile = FabricationProfile::decode(&canonical_bytes(&base)).unwrap();
    let exported = profile.encode().unwrap();
    assert_eq!(FabricationProfile::decode(&exported).unwrap(), profile);

    for (field, label) in [
        ("tg", "Material Tg report provenance"),
        ("dielectric", "Material dielectric report provenance"),
        ("thermal_conductivity", "Material thermal conductivity report provenance"),
        ("cte", "Material CTE report provenance"),
        ("dielectric_strength", "Material dielectric strength report provenance"),
        ("cti", "Material CTI report provenance"),
    ] {
        for (bad_locator, expected) in [
            ("file:///synthetic/report.pdf", "locator must not contain a machine-local file path"),
            ("/synthetic/report.pdf", "locator must not contain a machine-local file path"),
            ("~/synthetic/report.pdf", "locator must not contain a machine-local file path"),
            ("../synthetic/report.pdf", "locator must not contain a machine-local file path"),
            ("./synthetic/report.pdf", "locator must not contain a machine-local file path"),
            ("C:\\synthetic\\report.pdf", "locator must not contain a machine-local file path"),
            ("C:synthetic\\report.pdf", "locator must not contain a machine-local file path"),
            ("\\\\synthetic\\share\\report.pdf", "locator must not contain a machine-local file path"),
            ("https://user:secret@example.invalid/report.pdf", "locator must not contain embedded credentials"),
            ("https://example.invalid/report.pdf?token=secret", "locator URL must not contain query parameters; use a stable citation URL"),
        ] {
            let mut candidate = base.clone();
            candidate["offered_stackups"][0]["setup"]["materials"][0][field][0]["source"]["locator"] = json!(bad_locator);
            assert_decode_err_contains(&candidate, &format!("{label} {expected}"));
        }
        for valid_locator in ["https://example.invalid/reports/synthetic#table-1", "IPC-4101/21"] {
            let mut candidate = base.clone();
            candidate["offered_stackups"][0]["setup"]["materials"][0][field][0]["source"]["locator"] = json!(valid_locator);
            assert!(FabricationProfile::decode(&canonical_bytes(&candidate)).is_ok(), "report={field} locator={valid_locator}");
        }
    }
}

/// Plated and unplated minimum finished holes may equal but never exceed their minimum tool
/// drills; each pair is checked only when both of its fields are present.
#[test]
fn hole_finished_diameters_must_not_exceed_tool_drills() {
    let base = full_synthetic_profile_json();
    for (finished, drill, expected) in [
        ("min_finished_plated_hole_nm", "min_tool_drill_plated_nm", "Minimum finished plated hole must not exceed minimum tool drill plated hole"),
        (
            "min_finished_unplated_hole_nm",
            "min_tool_drill_unplated_nm",
            "Minimum finished unplated hole must not exceed minimum tool drill unplated hole",
        ),
    ] {
        let mut equal = base.clone();
        equal["constraints"]["holes"][finished] = json!(300_000);
        equal["constraints"]["holes"][drill] = json!(300_000);
        assert!(FabricationProfile::decode(&canonical_bytes(&equal)).is_ok());

        let mut over = equal.clone();
        over["constraints"]["holes"][finished] = json!(300_001);
        assert_decode_err_contains(&over, expected);

        let mut finished_only = over.clone();
        finished_only["constraints"]["holes"].as_object_mut().unwrap().remove(drill);
        assert!(FabricationProfile::decode(&canonical_bytes(&finished_only)).is_ok());

        let mut drill_only = over.clone();
        drill_only["constraints"]["holes"].as_object_mut().unwrap().remove(finished);
        assert!(FabricationProfile::decode(&canonical_bytes(&drill_only)).is_ok());
    }
}

/// Copper, hole and silkscreen constraints accept their exact boundaries and refuse the first invalid value.
#[test]
fn copper_hole_and_silkscreen_boundaries_are_enforced() {
    let base = full_synthetic_profile_json();

    // Copper last-good and first-bad values.
    let mut copper_min = base.clone();
    copper_min["constraints"]["copper"] = json!({
        "min_trace_width_nm": 1,
        "min_copper_spacing_nm": 1,
        "copper_to_edge_clearance_nm": 0
    });
    assert!(FabricationProfile::decode(&canonical_bytes(&copper_min)).is_ok());

    let mut copper_max = base.clone();
    copper_max["constraints"]["copper"] = json!({
        "min_trace_width_nm": MAX_DIMENSION_NM,
        "min_copper_spacing_nm": MAX_DIMENSION_NM,
        "copper_to_edge_clearance_nm": MAX_DIMENSION_NM
    });
    assert!(FabricationProfile::decode(&canonical_bytes(&copper_max)).is_ok());

    for (field, bad, expected) in [
        ("min_trace_width_nm", 0, "Minimum trace width must be from 1"),
        ("min_trace_width_nm", MAX_DIMENSION_NM + 1, "Minimum trace width must be from 1"),
        ("min_copper_spacing_nm", 0, "Minimum copper spacing must be from 1"),
        ("min_copper_spacing_nm", MAX_DIMENSION_NM + 1, "Minimum copper spacing must be from 1"),
        ("copper_to_edge_clearance_nm", -1, "Copper-to-edge clearance must be from 0"),
        ("copper_to_edge_clearance_nm", MAX_DIMENSION_NM + 1, "Copper-to-edge clearance must be from 0"),
    ] {
        let mut candidate = base.clone();
        candidate["constraints"]["copper"][field] = json!(bad);
        assert_decode_err_contains(&candidate, expected);
    }

    // Hole land vs annular ring boundary: land = 2*ring + 1 passes, land = 2*ring fails.
    let mut ring_ok = base.clone();
    ring_ok["constraints"]["holes"]["min_annular_ring_nm"] = json!(100_000);
    ring_ok["constraints"]["holes"]["min_via_land_diameter_nm"] = json!(200_001);
    assert!(FabricationProfile::decode(&canonical_bytes(&ring_ok)).is_ok());
    ring_ok["constraints"]["holes"]["min_via_land_diameter_nm"] = json!(200_000);
    assert_decode_err_contains(&ring_ok, "must exceed twice the minimum annular ring");

    let mut zero_hole = base.clone();
    zero_hole["constraints"]["holes"]["min_hole_to_hole_clearance_nm"] = json!(0);
    assert_decode_err_contains(&zero_hole, "Minimum hole-to-hole clearance must be from 1");

    // Silkscreen stroke <= text_height / 2 boundary.
    let mut silk = base.clone();
    silk["constraints"]["silkscreen"] = json!({
        "min_text_height_nm": 800_000,
        "min_stroke_width_nm": 400_000,
        "min_pad_or_mask_clearance_nm": 0
    });
    assert!(FabricationProfile::decode(&canonical_bytes(&silk)).is_ok());
    silk["constraints"]["silkscreen"]["min_stroke_width_nm"] = json!(400_001);
    assert_decode_err_contains(&silk, "at most half the minimum text height");
    silk["constraints"]["silkscreen"]["min_stroke_width_nm"] = json!(100_000);
    silk["constraints"]["silkscreen"]["min_text_height_nm"] = json!(MAX_SILKSCREEN_NM + 1);
    assert_decode_err_contains(&silk, "Minimum silkscreen text height must be from 1");
}

/// Via capabilities cannot be unchecked booleans; unsupported, span, dimension, ratio and stacking conflicts fail.
#[test]
fn via_capabilities_require_coherent_spans_dimensions_and_policies() {
    let base = full_synthetic_profile_json();

    // Explicitly unsupported capabilities with no extra fields are accepted.
    let mut unsupported_ok = base.clone();
    unsupported_ok["constraints"]["via_capabilities"] = json!({
        "through": {"supported": false},
        "blind_buried": {"supported": false},
        "microvia": {"supported": false}
    });
    assert!(FabricationProfile::decode(&canonical_bytes(&unsupported_ok)).is_ok());

    // Unsupported capability declaring dimensions or spans is refused.
    for (group, payload, expected) in [
        ("through", json!({"supported": false, "min_drill_nm": 200_000}), "Unsupported through-via capability"),
        (
            "blind_buried",
            json!({"supported": false, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}]}),
            "Unsupported blind/buried via capability",
        ),
        ("microvia", json!({"supported": false, "stacked": "prohibited"}), "Unsupported microvia capability"),
    ] {
        let mut candidate = base.clone();
        candidate["constraints"]["via_capabilities"][group] = payload;
        assert_decode_err_contains(&candidate, expected);
    }

    // Supported microvia cannot be a bare boolean; spans, diameter, land and aspect ratio must agree.
    for (bad_microvia, expected) in [
        (json!({"supported": true}), "requires at least one permitted layer span"),
        (
            json!({"supported": true, "permitted_spans": [], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "requires at least one permitted layer span",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 0, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "requires 1 <= start_copper_index < end_copper_index",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 2, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "requires 1 <= start_copper_index < end_copper_index",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 65}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "requires 1 <= start_copper_index < end_copper_index",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}, {"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "Duplicate Microvia permitted span",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "requires min_diameter_nm",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "max_aspect_ratio": "0.75"}),
            "requires min_land_diameter_nm",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000}),
            "requires max_aspect_ratio",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 150_000, "max_diameter_nm": 149_999, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75"}),
            "at least its minimum diameter",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 199_999, "min_annular_ring_nm": 50_000, "max_aspect_ratio": "0.75"}),
            "must accommodate minimum diameter plus twice the annular ring",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0"}),
            "must be greater than 0 and at most 100",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "-0.75"}),
            "must be greater than 0 and at most 100",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.750"}),
            "canonical decimal in unit",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "100.1"}),
            "must be greater than 0 and at most 100",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "75%"}),
            "canonical decimal in unit",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75", "stacked": "prohibited", "max_stacked_levels": 2}),
            "conflicts with prohibited stacking",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75", "stacked": "allowed", "max_stacked_levels": 1}),
            "requires max_stacked_levels of at least 2",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75", "max_stacked_levels": 0}),
            "max_stacked_levels must be from 1 to 8",
        ),
        (
            json!({"supported": true, "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}], "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "0.75", "stacked": {"allowed": null}}),
            "invalid type: map",
        ),
    ] {
        let mut candidate = base.clone();
        candidate["constraints"]["via_capabilities"]["microvia"] = bad_microvia;
        assert_decode_err_contains(&candidate, expected);
    }

    // Through-via finished hole cannot exceed tool drill, and aspect ratio accepts exact 100.
    let mut through = base.clone();
    through["constraints"]["via_capabilities"]["through"]["max_aspect_ratio"] = json!("100");
    assert!(FabricationProfile::decode(&canonical_bytes(&through)).is_ok());
    through["constraints"]["via_capabilities"]["through"]["min_finished_hole_nm"] = json!(250_001);
    assert_decode_err_contains(&through, "must not exceed minimum tool drill");

    // Blind/buried requires spans, hole and land when supported.
    let mut blind_bare = base.clone();
    blind_bare["constraints"]["via_capabilities"]["blind_buried"] = json!({"supported": true});
    assert_decode_err_contains(&blind_bare, "requires at least one permitted layer span");
}

/// Offered stackups validate unique IDs/names, thickness range bounds and self-contained material pins.
#[test]
fn offered_stackups_validate_identities_thickness_bounds_and_material_pins() {
    let base = full_synthetic_profile_json();

    // Boundary equality on thickness bounds passes; 1 nm outside fails.
    let mut at_bounds = base.clone();
    at_bounds["offered_stackups"][0]["min_finished_thickness_nm"] = json!(1_600_000);
    at_bounds["offered_stackups"][0]["max_finished_thickness_nm"] = json!(1_600_000);
    assert!(FabricationProfile::decode(&canonical_bytes(&at_bounds)).is_ok());

    let mut below_min = base.clone();
    below_min["offered_stackups"][0]["min_finished_thickness_nm"] = json!(1_600_001);
    assert_decode_err_contains(&below_min, "below its minimum thickness bound");

    let mut above_max = base.clone();
    above_max["offered_stackups"][0]["max_finished_thickness_nm"] = json!(1_599_999);
    assert_decode_err_contains(&above_max, "exceeds its maximum thickness bound");

    let mut inverted_bounds = base.clone();
    inverted_bounds["offered_stackups"][0]["min_finished_thickness_nm"] = json!(1_800_000);
    inverted_bounds["offered_stackups"][0]["max_finished_thickness_nm"] = json!(1_500_000);
    assert_decode_err_contains(&inverted_bounds, "must not exceed maximum thickness");

    // Duplicate offered stackup ID or name fails.
    let mut dup_id = base.clone();
    let mut second = dup_id["offered_stackups"][0].clone();
    second["name"] = json!("Second Stackup");
    dup_id["offered_stackups"].as_array_mut().unwrap().push(second);
    assert_decode_err_contains(&dup_id, "Offered stackup IDs must be unique");

    let mut dup_name = base.clone();
    let mut second = dup_name["offered_stackups"][0].clone();
    second["id"] = json!(Uuid::from_u128(0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_0011));
    dup_name["offered_stackups"].as_array_mut().unwrap().push(second);
    assert_decode_err_contains(&dup_name, "Offered stackup names must be unique");

    // Dangling material reference inside an offered stackup is refused.
    let mut missing_material = base.clone();
    missing_material["offered_stackups"][0]["setup"]["materials"] = json!([]);
    assert_decode_err_contains(&missing_material, "missing material revision");
}

/// Replace the keyed object at `pointer` with the positional array a derived struct decoder accepts,
/// listing its values in declaration order.
fn positional_at(base: &Value, pointer: &str, fields: &[&str]) -> Value {
    let mut candidate = base.clone();
    let record = candidate.pointer_mut(pointer).unwrap();
    let object = record.as_object().unwrap();
    let values: Vec<Value> = fields.iter().map(|field| object[*field].clone()).collect();
    *record = Value::Array(values);
    candidate
}

/// The profile root, nested records and records inside the embedded setup accept only keyed
/// objects. The native setup reader still accepts its existing positional material encodings.
#[test]
fn positional_json_arrays_are_refused_for_the_document_and_every_nested_record() {
    let base = full_synthetic_profile_json();
    FabricationProfile::decode(&canonical_bytes(&base)).unwrap();

    let span = &["start_copper_index", "end_copper_index"][..];
    for (pointer, fields) in [
        (
            "",
            &["format", "id", "revision", "name", "fabricator", "process", "version_date", "provenance", "units", "constraints", "offered_stackups"]
                [..],
        ),
        ("/provenance", &["document", "revision", "locator"][..]),
        ("/units", &["length", "ratio"][..]),
        ("/constraints", &["copper", "holes", "via_capabilities", "silkscreen"][..]),
        ("/constraints/copper", &["min_trace_width_nm", "min_copper_spacing_nm", "copper_to_edge_clearance_nm"][..]),
        (
            "/constraints/holes",
            &[
                "min_finished_plated_hole_nm",
                "min_tool_drill_plated_nm",
                "min_finished_unplated_hole_nm",
                "min_tool_drill_unplated_nm",
                "min_via_land_diameter_nm",
                "min_annular_ring_nm",
                "min_hole_to_hole_clearance_nm",
            ][..],
        ),
        ("/constraints/via_capabilities", &["through", "blind_buried", "microvia"][..]),
        (
            "/constraints/via_capabilities/through",
            &["supported", "min_drill_nm", "min_finished_hole_nm", "min_land_diameter_nm", "min_annular_ring_nm", "max_aspect_ratio"][..],
        ),
        (
            "/constraints/via_capabilities/blind_buried",
            &[
                "supported",
                "permitted_spans",
                "min_drill_nm",
                "min_finished_hole_nm",
                "min_land_diameter_nm",
                "min_annular_ring_nm",
                "max_aspect_ratio",
                "stacked",
                "staggered",
            ][..],
        ),
        ("/constraints/via_capabilities/blind_buried/permitted_spans/1", span),
        (
            "/constraints/via_capabilities/microvia",
            &[
                "supported",
                "permitted_spans",
                "min_diameter_nm",
                "max_diameter_nm",
                "min_land_diameter_nm",
                "min_annular_ring_nm",
                "max_aspect_ratio",
                "stacked",
                "staggered",
                "max_stacked_levels",
            ][..],
        ),
        ("/constraints/via_capabilities/microvia/permitted_spans/0", span),
        ("/constraints/silkscreen", &["min_text_height_nm", "min_stroke_width_nm", "min_pad_or_mask_clearance_nm"][..]),
        ("/offered_stackups/0", &["id", "name", "min_finished_thickness_nm", "max_finished_thickness_nm", "setup"][..]),
        ("/offered_stackups/0/setup", &["materials", "layers", "stackup"][..]),
    ] {
        let candidate = positional_at(&base, pointer, fields);
        let error = FabricationProfile::decode(&canonical_bytes(&candidate)).unwrap_err();
        assert!(error.contains("a keyed JSON object"), "positional record at {pointer:?} must be refused, got {error:?}");
    }

    let setup_pointer = "/offered_stackups/0/setup";
    let setup = base.pointer(setup_pointer).unwrap();
    let native: BoardSetup = serde_json::from_slice(&canonical_bytes(setup)).unwrap();
    for (pointer, fields) in
        [("/stackup/strata/1/construction/material", &["id", "revision"][..]), ("/materials/0/source", &["document", "revision", "locator"][..])]
    {
        let candidate = positional_at(&base, &format!("{setup_pointer}{pointer}"), fields);
        let candidate_setup = candidate.pointer(setup_pointer).unwrap();
        let decoded: BoardSetup = serde_json::from_slice(&canonical_bytes(candidate_setup)).unwrap();
        assert_eq!(decoded, native, "native BoardSetup behaviour at {pointer}");
        assert_decode_err_contains(&candidate, "a keyed JSON object");
    }

    // A declared record list (plies) and UUID list (group membership) remain legal arrays.
    let mut with_lists = base.clone();
    let stackup = &mut with_lists.pointer_mut(setup_pointer).unwrap()["stackup"];
    let pin = stackup["strata"][1]["construction"]["material"].clone();
    stackup["strata"][1]["construction"] = json!({
        "kind": "prepreg",
        "plies": [{"id": "aaaabbbb-cccc-dddd-eeee-ffff00000003", "material": pin}]
    });
    let front_copper = stackup["strata"][0]["layer"].clone();
    stackup["layer_groups"] = json!([{
        "id": "aaaabbbb-cccc-dddd-eeee-ffff00000004", "name": "Front signals", "layers": [front_copper]
    }]);
    FabricationProfile::decode(&canonical_bytes(&with_lists)).unwrap();
    for (pointer, fields) in
        [("/stackup/strata/1/construction/plies/0/material", &["id", "revision"][..]), ("/stackup/layer_groups/0", &["id", "name", "layers"][..])]
    {
        let candidate = positional_at(&with_lists, &format!("{setup_pointer}{pointer}"), fields);
        assert_decode_err_contains(&candidate, "a keyed JSON object");
    }

    // Raw text roots: an empty or positional top-level array is never a profile document.
    for raw in [&b"[]\n"[..], &br#"["pcbcraft-fabrication-profile/1"]"#[..]] {
        let error = FabricationProfile::decode(raw).unwrap_err();
        assert!(error.contains("a keyed JSON object"), "{error}");
    }
}

/// Documented refusals for blind/buried presence, through and blind/buried land geometry, nil
/// offered-stackup identities and the offered-stackup cap, each beside a passing boundary.
#[test]
fn via_land_geometry_and_offered_stackup_limits_are_enforced() {
    let base = full_synthetic_profile_json();
    FabricationProfile::decode(&canonical_bytes(&base)).unwrap();
    let vias = "/constraints/via_capabilities";

    // A supported blind/buried capability needs a hole size and a land diameter.
    let mut no_hole = base.clone();
    let blind = no_hole.pointer_mut(&format!("{vias}/blind_buried")).unwrap().as_object_mut().unwrap();
    blind.remove("min_drill_nm");
    blind.remove("min_finished_hole_nm");
    assert_decode_err_contains(&no_hole, "requires min_drill_nm or min_finished_hole_nm");

    let mut drill_only = base.clone();
    drill_only.pointer_mut(&format!("{vias}/blind_buried")).unwrap().as_object_mut().unwrap().remove("min_finished_hole_nm");
    FabricationProfile::decode(&canonical_bytes(&drill_only)).unwrap();

    let mut no_land = base.clone();
    no_land.pointer_mut(&format!("{vias}/blind_buried")).unwrap().as_object_mut().unwrap().remove("min_land_diameter_nm");
    assert_decode_err_contains(&no_land, "Supported blind/buried via capability requires min_land_diameter_nm");

    // Through (drill 250 um, ring 100 um) and blind/buried (drill 150 um, ring 75 um): the land must
    // exceed every stated hole and hold the largest hole plus twice the ring; equality with the sum passes.
    for (kind, label, drill, ring) in [("through", "Through-via", 250_000, 100_000), ("blind_buried", "Blind/buried via", 150_000, 75_000)] {
        let pointer = format!("{vias}/{kind}");

        let mut land_at_hole = base.clone();
        let capability = land_at_hole.pointer_mut(&pointer).unwrap().as_object_mut().unwrap();
        capability.remove("min_annular_ring_nm");
        capability.insert("min_land_diameter_nm".into(), json!(drill));
        assert_decode_err_contains(&land_at_hole, &format!("{label} minimum land diameter must exceed its minimum hole diameter"));

        let mut land_above_hole = land_at_hole.clone();
        land_above_hole.pointer_mut(&pointer).unwrap()["min_land_diameter_nm"] = json!(drill + 1);
        FabricationProfile::decode(&canonical_bytes(&land_above_hole)).unwrap();

        let mut land_short_of_ring = base.clone();
        land_short_of_ring.pointer_mut(&pointer).unwrap()["min_land_diameter_nm"] = json!(drill + 2 * ring - 1);
        assert_decode_err_contains(
            &land_short_of_ring,
            &format!("{label} minimum land diameter must accommodate hole diameter plus twice the annular ring"),
        );

        let mut land_at_ring = base.clone();
        land_at_ring.pointer_mut(&pointer).unwrap()["min_land_diameter_nm"] = json!(drill + 2 * ring);
        FabricationProfile::decode(&canonical_bytes(&land_at_ring)).unwrap();
    }

    // Offered stackups need a non-nil identity.
    let mut nil_stackup = base.clone();
    nil_stackup["offered_stackups"][0]["id"] = json!(Uuid::nil());
    assert_decode_err_contains(&nil_stackup, "Offered stackup ID must be non-nil");

    // Up to 32 distinct offered stackups are accepted; a 33rd is refused.
    let template = base["offered_stackups"][0].clone();
    let stackups = |count: u128| -> Value {
        Value::Array(
            (0..count)
                .map(|index| {
                    let mut stackup = template.clone();
                    stackup["id"] = json!(Uuid::from_u128(0xaaaa_bbbb_cccc_dddd_eeee_ffff_0001_0000 + index));
                    stackup["name"] = json!(format!("Synthetic offered stackup {index}"));
                    stackup
                })
                .collect(),
        )
    };
    let mut at_cap = base.clone();
    at_cap["offered_stackups"] = stackups(MAX_OFFERED_STACKUPS as u128);
    let decoded = FabricationProfile::decode(&canonical_bytes(&at_cap)).unwrap();
    assert_eq!(decoded.offered_stackups.len(), MAX_OFFERED_STACKUPS);

    let mut over_cap = base.clone();
    over_cap["offered_stackups"] = stackups(MAX_OFFERED_STACKUPS as u128 + 1);
    assert_decode_err_contains(&over_cap, "supports at most 32 offered stackups");
}

/// Build a valid profile fixture with 32 offered stackups and the requested per-offer material
/// counts, trimming `trim_first_last_locator` ASCII bytes from offer 0's final material locator.
fn large_offered_stackups_profile_json(material_counts: &[usize], trim_first_last_locator: usize) -> Value {
    let front_layer = Uuid::from_u128(2);
    let back_layer = Uuid::from_u128(3);
    let stackup_id = Uuid::from_u128(4);
    let dielectric_id = Uuid::from_u128(5);
    let locator_prefix = "https://example.invalid/";
    let max_locator_fill = 1024 - locator_prefix.len();
    let document = "D".repeat(200);
    let revision = "R".repeat(80);
    let offered: Vec<Value> = material_counts
        .iter()
        .enumerate()
        .map(|(offer_index, &mat_count)| {
            let materials: Vec<Value> = (0..mat_count)
                .map(|mat_index| {
                    let trim = if offer_index == 0 && mat_index + 1 == mat_count { trim_first_last_locator } else { 0 };
                    let locator = format!("{locator_prefix}{}", "L".repeat(max_locator_fill - trim));
                    json!({
                        "id": Uuid::from_u128(100 + mat_index as u128),
                        "revision": 1,
                        "name": "Laminate",
                        "source": {
                            "document": document,
                            "revision": revision,
                            "locator": locator
                        }
                    })
                })
                .collect();
            json!({
                "id": Uuid::from_u128(200 + offer_index as u128),
                "name": format!("Option {offer_index:02}"),
                "setup": {
                    "materials": materials,
                    "layers": [
                        {"id": front_layer, "name": "Front", "purpose": "copper", "side": "front"},
                        {"id": back_layer, "name": "Back", "purpose": "copper", "side": "back"}
                    ],
                    "stackup": {
                        "id": stackup_id,
                        "strata": [
                            {"kind": "copper", "layer": front_layer},
                            {
                                "kind": "dielectric",
                                "id": dielectric_id,
                                "construction": {
                                    "kind": "core",
                                    "material": {"id": Uuid::from_u128(100), "revision": 1}
                                }
                            },
                            {"kind": "copper", "layer": back_layer}
                        ]
                    }
                }
            })
        })
        .collect();
    json!({
        "format": CURRENT_FORMAT,
        "id": Uuid::from_u128(1),
        "revision": 1,
        "name": "Boundary Profile",
        "version_date": "2026-11-28",
        "provenance": {"document": "Synthetic Capability Spec"},
        "units": {"length": "nm", "ratio": "1"},
        "constraints": {},
        "offered_stackups": offered
    })
}

/// Eight maximal profiles fit exactly; another small record cannot publish even though both
/// the revision and identity tables still have space.
#[test]
fn catalog_byte_ceiling_precedes_publication() {
    let mut counts = vec![20; MAX_OFFERED_STACKUPS];
    counts[0] = 22;
    let excess = canonical_bytes(&large_offered_stackups_profile_json(&counts, 0)).len() - MAX_PROFILE_BYTES;
    let value = large_offered_stackups_profile_json(&counts, excess);
    let record = FabricationProfile::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(record.encode().unwrap().len(), MAX_PROFILE_BYTES);
    let mut s = crate::Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut project = s.snapshot().unwrap();
    let catalog = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).fabrication_profiles);
    for index in 1..=MAX_CATALOG_BYTES / MAX_PROFILE_BYTES {
        let mut profile = record.clone();
        profile.id = Uuid::from_u128(index as u128);
        catalog.heads.push(ProfileHead { profile: profile.id, revision: 1, removed: false });
        catalog.revisions.push(std::sync::Arc::new(profile));
    }
    catalog.validate(None).unwrap();
    s.open_snapshot(project);
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len(), s.redo.len());
    let mut extra = value;
    extra.as_object_mut().unwrap().remove("offered_stackups");
    extra["id"] = json!(Uuid::from_u128(99));
    let error = s.apply(SET_FABRICATION_PROFILE, &json!({"expected_revision":s.revision(),"profile":extra["id"],"content":extra})).unwrap_err();
    assert!(matches!(error, crate::CommandError::InvalidParams(m) if m.contains("8 MiB")));
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
}

/// Import, validation, construction and canonical export agree on the 1 MiB canonical size bound:
/// a compact input at exact 1,048,576 canonical bytes imports and exports unchanged, while compact
/// inputs expanding to 1,048,577 bytes (trailing newline boundary) or well past 1 MiB are refused.
#[test]
fn compact_import_and_canonical_export_share_the_one_mib_bound() {
    let mut counts = vec![20; MAX_OFFERED_STACKUPS];
    counts[0] = 22;
    let untrimmed = large_offered_stackups_profile_json(&counts, 0);
    let excess = canonical_bytes(&untrimmed).len().checked_sub(MAX_PROFILE_BYTES).unwrap();
    assert!(excess > 0 && excess < 900, "unexpected untrimmed excess {excess}");

    // Exact canonical boundary (1,048,576 bytes including trailing newline): compact import,
    // validation, programmatic construction and canonical export all succeed and round-trip.
    let at_cap = large_offered_stackups_profile_json(&counts, excess);
    let compact_at_cap = serde_json::to_vec(&at_cap).unwrap();
    assert!(compact_at_cap.len() < MAX_PROFILE_BYTES);
    assert_eq!(canonical_bytes(&at_cap).len(), MAX_PROFILE_BYTES);
    let decoded = FabricationProfile::decode(&compact_at_cap).unwrap();
    decoded.validate().unwrap();
    let exported = decoded.encode().unwrap();
    assert_eq!(exported.len(), MAX_PROFILE_BYTES);
    assert_eq!(FabricationProfile::decode(&exported).unwrap(), decoded);
    let constructed = FabricationProfile::new(
        decoded.name.clone(),
        decoded.version_date.clone(),
        decoded.provenance.clone(),
        decoded.constraints.clone(),
        decoded.offered_stackups.clone(),
    )
    .unwrap();
    assert_eq!(constructed.encode().unwrap().len(), MAX_PROFILE_BYTES);

    // One byte beyond the canonical boundary (1,048,577 bytes, tripping on the trailing newline)
    // while still well under 1 MiB in compact form: decode, validate, encode and new all refuse.
    let just_over_cap = large_offered_stackups_profile_json(&counts, excess - 1);
    let canonical_just_over = canonical_bytes(&just_over_cap);
    assert_eq!(canonical_just_over.len(), MAX_PROFILE_BYTES + 1);
    let raw_over_err = FabricationProfile::decode(&canonical_just_over).unwrap_err();
    assert!(raw_over_err.contains("exceeds 1 MiB"), "{raw_over_err}");
    let compact_just_over = serde_json::to_vec(&just_over_cap).unwrap();
    assert!(compact_just_over.len() < MAX_PROFILE_BYTES);
    let decode_err = FabricationProfile::decode(&compact_just_over).unwrap_err();
    assert!(decode_err.contains("exceeds 1 MiB"), "{decode_err}");

    let mut mutated = decoded.clone();
    mutated.name.push('x');
    let validate_err = mutated.validate().unwrap_err();
    let encode_err = mutated.encode().unwrap_err();
    let new_err = FabricationProfile::new(
        mutated.name.clone(),
        mutated.version_date.clone(),
        mutated.provenance.clone(),
        mutated.constraints.clone(),
        mutated.offered_stackups.clone(),
    )
    .unwrap_err();
    assert_eq!(validate_err, decode_err);
    assert_eq!(encode_err, decode_err);
    assert_eq!(new_err, decode_err);

    // Compact payload still below 1 MiB whose pretty body exceeds 1 MiB mid-serialization
    // (32 offers x 22 materials): refused consistently on decode.
    let wide_counts = vec![22; MAX_OFFERED_STACKUPS];
    let wide_over = large_offered_stackups_profile_json(&wide_counts, 0);
    let compact_wide = serde_json::to_vec(&wide_over).unwrap();
    assert!(compact_wide.len() < MAX_PROFILE_BYTES);
    assert!(canonical_bytes(&wide_over).len() > MAX_PROFILE_BYTES);
    let wide_err = FabricationProfile::decode(&compact_wide).unwrap_err();
    assert_eq!(wide_err, decode_err);
}
