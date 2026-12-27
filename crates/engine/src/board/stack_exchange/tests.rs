//! Original stack exchange fixtures built through shared commands, without external board data.

use super::*;
use crate::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, Session};
use serde_json::json;

/// Author six known copper/dielectric strata through the complete shared setup command.
pub(super) fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":6,"expected_revision":session.revision()})).unwrap();
    let mut setup = json!(session.project().unwrap().board_setup().unwrap());
    let material = crate::board::materials::Material::new("Synthetic laminate".into()).unwrap();
    let reference = material.reference();
    let mut material = json!(material);
    material["dielectric"] = json!([{"dk_millionths":4_200_001,"df_millionths":15_001,"frequency_hz":1_000_000_000_u64,"basis":"typical","source":{"document":"Synthetic report"}}]);
    material["tg"] = json!([{"temperature_milli_c":170_001,"method":"dsc","basis":"measured","source":{"document":"Synthetic report"}}]);
    setup["materials"] = json!([material]);
    for (index, stratum) in setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().enumerate() {
        if index % 2 == 0 {
            stratum["thickness_nm"] = json!(35_001);
            stratum["thickness_tolerance_nm"] = json!(100);
            stratum["role"] = json!(if index == 4 { "plane" } else { "signal" });
            stratum["base_copper"] = json!({"weight_milli_oz":1001});
        } else {
            stratum["thickness_nm"] = json!(200_003);
            stratum["thickness_tolerance_nm"] = json!(1001);
            stratum["construction"] = json!({"kind":"core","material":reference});
        }
    }
    setup["stackup"]["finished_thickness_nm"] = json!(1_210_021);
    setup["stackup"]["finished_thickness_tolerance_nm"] = json!(100_001);
    session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
    session
}

/// All specified dimensions use exact decimal strings; exporting never changes the source session.
#[test]
fn specified_six_layer_export_is_read_only_and_exact() {
    let session = fixture();
    let before = session.inspect();
    let result = export(session.project().unwrap().board_setup().unwrap(), "2026-01-01T00:00:00Z").unwrap();
    let doc = roxmltree::Document::parse(&result.xml).unwrap();
    assert_eq!(doc.root_element().attribute("revision"), Some("C"));
    let header = doc.descendants().find(|n| n.tag_name().name() == "CadHeader").unwrap();
    assert_eq!(header.attribute("units"), Some("MILLIMETER"));
    let layers: Vec<_> = doc.descendants().filter(|n| n.tag_name().name() == "StackupLayer").collect();
    assert_eq!(layers.len(), 11);
    assert_eq!(layers[0].attribute("thickness"), Some("0.035001"));
    assert_eq!(layers[1].attribute("thickness"), Some("0.200003"));
    assert_eq!(layers[1].attribute("tolMinus"), Some("0.001001"));
    assert_eq!(session.inspect(), before);
    assert!(!result.xml.contains("pcbcraft-board/"));
    assert!(result.unmapped_fields.iter().any(|f| f == "layer.id"));
}

/// Unknown required values and unrepresentable XML attributes fail before producing output.
#[test]
fn strict_export_does_not_guess_missing_values_or_timestamp() {
    let session = fixture();
    let current = session.project().unwrap().board_setup().unwrap();
    for field in ["finished_thickness_nm", "finished_thickness_tolerance_nm"] {
        let mut value = json!(current);
        value["stackup"].as_object_mut().unwrap().remove(field);
        if field == "finished_thickness_nm" {
            value["stackup"].as_object_mut().unwrap().remove("finished_thickness_tolerance_nm");
        }
        let setup: BoardSetup = serde_json::from_value(value).unwrap();
        assert!(
            matches!(export(&setup, "2026-01-01T00:00:00Z").unwrap_err(), CommandError::InvalidParams(message) if message.contains("strict IPC-2581 export requires specified"))
        );
    }
    for stamp in ["", "2026-02-29T00:00:00Z", "2026-04-31T00:00:00Z", "2026-01-01T24:00:00Z", "2026-01-01T00:00:00"] {
        assert!(
            matches!(export(current, stamp).unwrap_err(), CommandError::InvalidParams(message) if message.contains("valid YYYY-MM-DDTHH:MM:SSZ"))
        );
    }
    assert!(export(current, "2024-02-29T23:59:59Z").is_ok());
    let mut value = json!(current);
    value["stackup"]["strata"][0].as_object_mut().unwrap().remove("thickness_tolerance_nm");
    assert!(
        matches!(export(&serde_json::from_value(value).unwrap(), "2026-01-01T00:00:00Z").unwrap_err(), CommandError::InvalidParams(message) if message.contains("specified stratum tolerance"))
    );
}

/// Attribute escaping preserves authored names, including names matching generated dielectric or group labels.
#[test]
fn layer_names_are_escaped_and_generated_names_do_not_collide() {
    let session = fixture();
    let mut value = json!(session.project().unwrap().board_setup().unwrap());
    let top = value["stackup"]["strata"][0]["layer"].clone();
    let inner_1 = value["stackup"]["strata"][2]["layer"].clone();
    let inner_2 = value["stackup"]["strata"][4]["layer"].clone();
    let bottom = value["stackup"]["strata"][10]["layer"].clone();
    for layer in value["layers"].as_array_mut().unwrap() {
        if layer["id"] == top {
            layer["name"] = json!("Top & \"signal\"");
        }
        if layer["id"] == inner_1 {
            layer["name"] = json!("laminate");
        }
        if layer["id"] == inner_2 {
            layer["name"] = json!("laminate-");
        }
        if layer["id"] == bottom {
            layer["name"] = json!("dielectric-1");
        }
    }
    let setup: BoardSetup = serde_json::from_value(value).unwrap();
    let result = export(&setup, "2026-01-01T00:00:00Z").unwrap();
    let doc = roxmltree::Document::parse(&result.xml).unwrap();
    let names: Vec<_> = doc.descendants().filter(|n| n.tag_name().name() == "Layer").map(|n| n.attribute("name").unwrap()).collect();
    let groups: Vec<_> = doc.descendants().filter(|n| n.tag_name().name() == "StackupGroup").map(|n| n.attribute("name").unwrap()).collect();
    assert!(names.contains(&"Top & \"signal\""));
    assert!(names.contains(&"laminate"));
    assert!(names.contains(&"laminate-"));
    assert!(names.contains(&"dielectric-1"));
    assert!(names.contains(&"dielectric-1-"));
    assert_eq!(groups, ["laminate--"]);
    let all_targets: Vec<_> = names.iter().chain(&groups).copied().collect();
    let unique: std::collections::BTreeSet<_> = all_targets.iter().copied().collect();
    assert_eq!(all_targets.len(), unique.len());
    for entry in doc.descendants().filter(|n| n.tag_name().name() == "StackupLayer") {
        let target = entry.attribute("layerOrGroupRef").unwrap();
        assert_eq!(names.iter().filter(|&&name| name == target).count(), 1, "layer target {target}");
        assert_eq!(groups.iter().filter(|&&name| name == target).count(), 0, "group target {target}");
        assert_eq!(all_targets.iter().filter(|&&name| name == target).count(), 1, "combined target {target}");
    }
    let round_trip = import(&setup, &result.xml, None).unwrap();
    assert_eq!(round_trip.setup, setup);
}

/// Own-export material identities and exactly matching numeric properties retain sourced records.
#[test]
fn own_six_layer_round_trip_preserves_exact_existing_reports() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let imported = import(setup, &xml, None).unwrap();
    assert_eq!(&imported.setup, setup);
    assert!(imported.reported_properties.is_empty());
    assert_eq!(imported.setup.materials(), setup.materials());
}

/// Two pinned revisions with identical mapped values retain their exact identities and provenance.
#[test]
fn own_export_preserves_two_exact_revisions_of_one_material() {
    let session = fixture();
    let mut setup = json!(session.project().unwrap().board_setup().unwrap());
    let first: crate::board::materials::Material = serde_json::from_value(setup["materials"][0].clone()).unwrap();
    let mut second = first.clone();
    second.revision += 1;
    second.dielectric[0].source.document = "A different synthetic report".into();
    setup["materials"].as_array_mut().unwrap().push(json!(second));
    setup["stackup"]["strata"][3]["construction"]["material"] = json!(second.reference());
    let setup: BoardSetup = serde_json::from_value(setup).unwrap();
    let xml = export(&setup, "2026-01-01T00:00:00Z").unwrap().xml;
    for reference in [first.reference(), second.reference()] {
        let key = material_spec_id(reference);
        assert_eq!(xml.matches(&format!("<Spec name=\"{key}\">")).count(), 1);
        assert!(xml.contains(&format!("<SpecRef id=\"{key}\"/>")));
    }
    let imported = import(&setup, &xml, None).unwrap();
    assert!(imported.reported_properties.is_empty());
    assert_eq!(imported.setup, setup);
    assert!(imported.setup.materials().contains(&first));
    assert!(imported.setup.materials().contains(&second));
}

/// External unqualified properties are visible in review, not converted to invented native reports.
#[test]
fn external_unqualified_material_values_are_reported_not_stored() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let identity = material_spec_id(setup.materials()[0].reference());
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml.replace(&identity, "external-material");
    let imported = import(setup, &xml, None).unwrap();
    assert!(imported.warnings.iter().any(|w| w.contains("reported, not stored")));
    assert_eq!(imported.reported_properties.len(), 3);
    assert!(imported.reported_properties.iter().any(|p| p.quantity == "dk" && p.value == 4_200_001 && p.frequency_hz == Some(1_000_000_000)));
    assert!(imported.reported_properties.iter().any(|p| p.quantity == "df" && p.value == 15_001));
    assert!(imported.reported_properties.iter().any(|p| p.quantity == "tg" && p.value == 170_001));
    let added = imported.setup.materials().iter().find(|m| m.id != setup.materials()[0].id).unwrap();
    assert!(added.dielectric.is_empty());
    assert!(added.tg.is_empty());
    for stratum in &imported.setup.stackup().strata {
        if let crate::board::setup::Stratum::Dielectric {
            construction: Some(crate::board::materials::Construction::Core { material: Some(reference), .. }),
            ..
        } = stratum
        {
            assert_eq!(*reference, added.reference());
        }
    }
}

/// Foreign specs without a single representable core reference stay in the report, not the catalog.
#[test]
fn foreign_prepreg_and_multi_spec_core_only_add_referenced_materials() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let native_ref = format!("<SpecRef id=\"{}\"/>", material_spec_id(setup.materials()[0].reference()));
    let specs = ["Foreign prepreg", "Foreign core A", "Foreign core B", "Foreign single core"]
        .iter()
        .enumerate()
        .map(|(index, name)| {
            format!(
                r#"<Spec name="foreign-{index}"><Dielectric type="PRODUCT_NAME"><Property text="{name}"/></Dielectric><Dielectric type="DIELECTRIC_CONSTANT"><Property value="4.2"/></Dielectric></Spec>"#
            )
        })
        .collect::<String>();
    let xml = xml
        .replacen("</CadHeader>", &format!("{specs}</CadHeader>"), 1)
        .replacen("layerFunction=\"DIELCORE\"", "layerFunction=\"DIELPREG\"", 1)
        .replacen(&native_ref, r#"<SpecRef id="foreign-0"/>"#, 1)
        .replacen(&native_ref, r#"<SpecRef id="foreign-1"/><SpecRef id="foreign-2"/>"#, 1)
        .replacen(&native_ref, r#"<SpecRef id="foreign-3"/>"#, 1);
    let imported = import(setup, &xml, None).unwrap();
    assert_eq!(imported.reported_properties.len(), 4);
    assert_eq!(imported.setup.materials().len(), setup.materials().len() + 1);
    assert!(imported.setup.materials().contains(&setup.materials()[0]));
    let added = imported.setup.materials().iter().find(|m| m.name == "Foreign single core").unwrap();
    assert!(added.dielectric.is_empty());
    let strata = &imported.setup.stackup().strata;
    use crate::board::{materials::Construction, setup::Stratum};
    assert!(matches!(&strata[1], Stratum::Dielectric { construction: None, .. }));
    assert!(matches!(&strata[3], Stratum::Dielectric { construction: Some(Construction::Core { material: None, .. }), .. }));
    assert!(matches!(
        &strata[5],
        Stratum::Dielectric { construction: Some(Construction::Core { material: Some(reference), .. }), .. }
            if *reference == added.reference()
    ));
}

/// Missing required physical values remain unknown with warnings; no schema defaults are invented.
#[test]
fn lenient_missing_thickness_is_unknown_and_revision_b_is_supported() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z")
        .unwrap()
        .xml
        .replace("revision=\"C\"", "revision=\"B\"")
        .replace("units=\"MILLIMETER\"", "units=\"MM\"")
        .replacen("thickness=\"0.035001\"", "", 1);
    let imported = import(setup, &xml, None).unwrap();
    assert_eq!(imported.setup.stackup().strata[0].thickness_nm(), None);
    assert!(imported.warnings.iter().any(|w| w.contains("thickness is absent")));
}

/// Unsafe or ambiguous XML fails atomically with a category and a value-free reason.
#[test]
fn malformed_or_unsafe_input_is_not_a_stack_candidate() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    for xml in ["<IPC-2581", "<!DOCTYPE IPC-2581 [<!ENTITY x SYSTEM 'file:///not-read'>]><IPC-2581 revision='C'/>"] {
        assert!(
            matches!(import(setup, xml, None).unwrap_err(), CommandError::InvalidParams(message) if message.contains("well-formed XML without a DTD"))
        );
    }
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    assert!(
        matches!(import(setup, &xml, Some("absent-stack")).unwrap_err(), CommandError::InvalidParams(message) if message.contains("select exactly one"))
    );
}

/// Authored front and back solder mask entries are reported in `unmapped_fields` when set and
/// omitted from `unmapped_fields` when absent.
#[test]
fn export_reports_solder_mask_entries_as_unmapped_only_when_set() {
    let mut session = fixture();
    let baseline = export(session.project().unwrap().board_setup().unwrap(), "2026-01-01T00:00:00Z").unwrap();
    assert!(!baseline.unmapped_fields.iter().any(|f| f == "stackup.front_solder_mask"));
    assert!(!baseline.unmapped_fields.iter().any(|f| f == "stackup.back_solder_mask"));

    let mask = json!({"thickness_nm": 25_000, "dk_millionths": 3_800_000, "df_millionths": 20_000, "material": "PSR-4000"});
    for (front, back) in [(true, false), (false, true), (true, true)] {
        let mut setup = json!(session.project().unwrap().board_setup().unwrap());
        let stackup = setup["stackup"].as_object_mut().unwrap();
        stackup.remove("front_solder_mask");
        stackup.remove("back_solder_mask");
        if front {
            stackup.insert("front_solder_mask".into(), mask.clone());
        }
        if back {
            stackup.insert("back_solder_mask".into(), mask.clone());
        }
        session.apply(SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": session.revision()})).unwrap();
        let exported = export(session.project().unwrap().board_setup().unwrap(), "2026-01-01T00:00:00Z").unwrap();
        assert_eq!(exported.unmapped_fields.iter().any(|f| f == "stackup.front_solder_mask"), front);
        assert_eq!(exported.unmapped_fields.iter().any(|f| f == "stackup.back_solder_mask"), back);
    }
}
