//! Reader edge cases use original XML produced from the shared-command synthetic fixture.

use super::{export, import, step_filter::preflight, tests::fixture, xml::MAX_XML_BYTES};
use crate::{
    CommandError,
    board::{
        materials::{Construction, Material, PrepregPly},
        setup::{BoardSetup, LayerPurpose, Stratum, ThicknessBasis, groups::candidate_from_setup},
    },
};
use serde_json::json;

/// Supported frequency spelling is exact; missing or unsupported context cannot become unknown.
#[test]
fn frequency_context_is_not_silently_discarded() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let equivalent = xml.replace("refValue=\"1000000000\"", "refValue=\"1e9\"");
    assert_eq!(&import(setup, &equivalent, None).unwrap().setup, setup);
    for (changed, reason) in [
        (xml.replace(" refUnit=\"Hz\"", ""), "frequency requires"),
        (xml.replace(" refValue=\"1000000000\"", ""), "frequency requires"),
        (xml.replace("refUnit=\"Hz\"", "refUnit=\"kHz\""), "frequency requires"),
        (xml.replace("refValue=\"1000000000\"", "refValue=\"-1\""), "frequency cannot be negative"),
        (xml.replace("refValue=\"1000000000\"", "refValue=\"0.5\""), "not an exactly representable decimal"),
    ] {
        assert!(matches!(import(setup, &changed, None), Err(CommandError::InvalidParams(message)) if message.contains(reason)), "{reason}");
    }
    let unspecified = xml.replace(" refValue=\"1000000000\" refUnit=\"Hz\"", "");
    let imported = import(setup, &unspecified, None).unwrap();
    assert_eq!(imported.reported_properties.len(), 3);
    assert!(imported.reported_properties.iter().all(|p| p.frequency_hz.is_none()));
    assert!(imported.warnings.iter().any(|w| w.contains("reported, not stored")));
}

/// Explicit unsupported units are refused instead of interpreting their values in another unit.
#[test]
fn material_units_are_not_guessed() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    for (changed, reason) in [
        (xml.replace("value=\"4.200001\"", "value=\"4.200001\" unit=\"PERCENT\""), "dimensionless material property unit"),
        (xml.replace("unit=\"CELCIUS\"", "unit=\"FAHRENHEIT\""), "glass transition temperature unit"),
        (xml.replace(" unit=\"CELCIUS\"", ""), "glass transition temperature unit"),
        (xml.replace("unit=\"OZ/SQ-FT\"", "unit=\"G/SQ-M\""), "copper weight unit"),
        (xml.replace("units=\"MILLIMETER\"", "units=\"METERS\""), "stackup length unit"),
    ] {
        assert!(matches!(import(setup, &changed, None), Err(CommandError::InvalidParams(message)) if message.contains(reason)), "{reason}");
    }
}

/// Exact input byte limits accept whitespace at the boundary, not one more byte.
#[test]
fn input_byte_budget_has_an_exact_boundary() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let mut xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    xml.extend(std::iter::repeat_n(' ', MAX_XML_BYTES - xml.len()));
    assert_eq!(&import(setup, &xml, None).unwrap().setup, setup);
    xml.push(' ');
    assert!(matches!(import(setup, &xml, None), Err(CommandError::InvalidParams(message)) if message.contains("XML byte budget")));
}

/// Small inputs encounter the same depth, attribute and namespace budgets as large Steps.
#[test]
fn xml_budgets_precede_the_first_dom_parse() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let nested = |n| format!("{}{}", "<x>".repeat(n), "</x>".repeat(n));
    let attrs = |n| (0..n).map(|i| format!(" a{i}='v'")).collect::<String>();
    let prefixes = |n| (0..n).map(|i| format!(" xmlns:p{i}='urn:{i}'")).collect::<String>();
    let insert = |content: &str| xml.replace("</IPC-2581>", &format!("{content}</IPC-2581>"));
    for content in [nested(127), format!("<x{}/>", attrs(128)), format!("<x{}/>", prefixes(63))] {
        assert_eq!(&import(setup, &insert(&content), None).unwrap().setup, setup);
    }
    for (content, reason) in [
        (nested(128), "nesting"),
        (nested(8000), "nesting"),
        (format!("<x{}/>", attrs(129)), "attribute"),
        (format!("<x{}/>", prefixes(64)), "namespace"),
        (format!("<x xmlns:p='{}'/>", "a".repeat(4096)), "namespace"),
    ] {
        assert!(matches!(import(setup, &insert(&content), None), Err(CommandError::InvalidParams(msg)) if msg.contains(reason)));
    }
}

/// The fallback cuts original byte ranges, even across encoding declarations, namespace resets,
/// prefixed Step names, empty elements and multibyte text before the first cut.
#[test]
fn step_filter_preserves_utf8_and_namespace_resets_at_both_sizes() {
    let session = fixture();
    let current = session.project().unwrap().board_setup().unwrap();
    let mut value = json!(current);
    let top = value["layers"].as_array_mut().unwrap().iter_mut().find(|l| l["name"] == "Top").unwrap();
    top["name"] = json!("Töp");
    let setup: BoardSetup = serde_json::from_value(value).unwrap();
    let xml = export(&setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let foreign = r#"<Step xmlns=""/><Layer xmlns="" name="Töp"/><Stackup xmlns="" name="other"/>"#;
    let extra = r#"<i:Step xmlns:i="http://webstds.ipc.org/2581"/>"#;
    let xml = xml.replace("<CadData>", &format!("<CadData>{foreign}{extra}"));
    for encoding in ["ISO-8859-1", "windows-1252"] {
        let small = xml.replace("UTF-8", encoding);
        let large = small.replace("</Step>", &format!("{}</Step>", "<Geometry/>".repeat(250_001)));
        let retained = preflight(&small).unwrap().without_steps(&small).unwrap();
        assert!(retained.contains(foreign));
        assert!(!retained.contains(extra));
        for input in [small, large] {
            assert_eq!(import(&setup, &input, None).unwrap().setup, setup);
        }
    }
}

/// Different prefixes do not make duplicate expanded attribute names valid in dropped geometry.
#[test]
fn step_filter_checks_expanded_attributes_at_both_sizes() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    for count in [0, 250_001] {
        let geometry = "<Geometry/>".repeat(count);
        let alias = r#"<x xmlns:a="urn:q" xmlns:b="urn:q" a:y="1" b:y="2"/>"#;
        let bad = xml.replace("</Step>", &format!("{geometry}{alias}</Step>"));
        assert!(matches!(import(setup, &bad, None), Err(CommandError::InvalidParams(message)) if message.contains("well-formed XML")));
        let distinct = bad.replace("xmlns:b=\"urn:q\"", "xmlns:b=\"urn:r\"");
        assert_eq!(&import(setup, &distinct, None).unwrap().setup, setup);
    }
}

/// An oversized same-namespace board Step is streamed instead of retained; all stack inputs survive.
#[test]
fn large_unrelated_step_does_not_exhaust_the_stack_node_budget() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let large = "<Geometry/>".repeat(250_001);
    let padded = |tail: &str| xml.replace("</Step>", &format!("{large}{tail}</Step>"));
    let valid = padded("");
    assert!(valid.len() < MAX_XML_BYTES);
    let imported = import(setup, &valid, None).unwrap();
    assert_eq!(&imported.setup, setup);
    assert!(imported.reported_properties.is_empty());
    for invalid_geometry in ["<Unclosed>", "<x:Unbound/>", "<Geometry value='&unknown;'/>"] {
        assert!(
            matches!(import(setup, &padded(invalid_geometry), None), Err(CommandError::InvalidParams(message)) if message.contains("well-formed XML"))
        );
    }
    let too_deep = padded(&format!("{}{}", "<Geometry>".repeat(129), "</Geometry>".repeat(129)));
    assert!(matches!(import(setup, &too_deep, None), Err(CommandError::InvalidParams(message)) if message.contains("XML nesting budget")));
}

/// Other retained nodes still count toward the parser's exact node budget. Only nodes outside
/// the dropped Step subtree count, because the fallback re-parses just the retained XML.
#[test]
fn parser_node_budget_has_an_exact_boundary() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let retained_nodes = |xml: &str| roxmltree::Document::parse(&preflight(xml).unwrap().without_steps(xml).unwrap()).unwrap().descendants().count();
    let nodes = retained_nodes(&xml);
    let mut xml = xml.replacen("</IPC-2581>", &format!("{}</IPC-2581>", "<ignored/>".repeat(250_000 - nodes)), 1);
    assert!(xml.len() < MAX_XML_BYTES);
    assert!(roxmltree::Document::parse(&xml).unwrap().descendants().count() > 250_000);
    assert_eq!(retained_nodes(&xml), 250_000);
    assert_eq!(&import(setup, &xml, None).unwrap().setup, setup);
    xml = xml.replacen("</IPC-2581>", "<ignored/></IPC-2581>", 1);
    assert_eq!(retained_nodes(&xml), 250_001);
    assert!(matches!(import(setup, &xml, None), Err(CommandError::InvalidParams(message)) if message.contains("not bounded, well-formed XML")));
}

/// Per-specification and combined transient properties accept the last value but not one more.
#[test]
fn transient_property_budget_has_an_exact_boundary() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let identity = super::material_spec_id(setup.materials()[0].reference());
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml.replace(&identity, "external-material");
    let start = xml.find("<Spec name=\"external-material\">").unwrap();
    let end = start + xml[start..].find("</Spec>").unwrap() + "</Spec>".len();
    let spec = &xml[start..end];
    for split in [false, true] {
        let candidate = |extra: usize| {
            let properties = "<Property value=\"4.200001\"/>".repeat(extra - if split { 3 } else { 0 });
            let extended = spec.replacen("</Spec>", &format!("<Dielectric type=\"DIELECTRIC_CONSTANT\">{properties}</Dielectric></Spec>"), 1);
            if split {
                let additional = extended.replacen("name=\"external-material\"", "name=\"second-material\"", 1);
                xml.replacen("</CadHeader>", &format!("{additional}</CadHeader>"), 1).replacen(
                    "<SpecRef id=\"external-material\"/>",
                    "<SpecRef id=\"second-material\"/>",
                    1,
                )
            } else {
                xml.replacen(spec, &extended, 1)
            }
        };
        let last_good = candidate(8189);
        assert!(last_good.len() < MAX_XML_BYTES);
        let imported = import(setup, &last_good, None).unwrap();
        assert_eq!(imported.reported_properties.len(), 8192);
        assert!(imported.warnings.iter().any(|w| w.contains("reported, not stored")));
        let original = &setup.materials()[0];
        assert_eq!(imported.setup.materials().iter().find(|m| m.id == original.id).unwrap(), original);
        // Distinct foreign spec IDs contribute separate reports, but both name the same core stock.
        assert_eq!(imported.setup.materials().len(), 2);
        let stock = imported.setup.materials().iter().find(|m| m.id != original.id).unwrap();
        assert_eq!(stock.name, original.name);
        assert!(stock.dielectric.is_empty());
        assert!(stock.tg.is_empty());
        for stratum in &imported.setup.stackup().strata {
            if let Stratum::Dielectric { construction, .. } = stratum {
                assert!(matches!(construction, Some(Construction::Core { material: Some(reference), .. }) if *reference == stock.reference()));
            }
        }
        assert!(
            matches!(import(setup, &candidate(8190), None), Err(CommandError::InvalidParams(message)) if message.contains("material properties exceed the review budget"))
        );
    }
}

/// Validate names by character count before building reports and accept a valid multibyte name.
#[test]
fn material_product_name_is_validated_before_building_reports() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let identity = super::material_spec_id(setup.materials()[0].reference());
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml.replace(&identity, "external-material");
    let valid_name = "板".repeat(80);
    let valid = import(setup, &xml.replace("Synthetic laminate", &valid_name), None).unwrap();
    assert_eq!(valid.reported_properties.len(), 3);
    assert!(valid.reported_properties.iter().all(|entry| entry.material == valid_name));
    let invalid_name = "板".repeat(81);
    let invalid = xml.replace("Synthetic laminate", &invalid_name).replace("value=\"4.200001\"", "value=\"invalid\"");
    assert!(matches!(import(setup, &invalid, None), Err(CommandError::InvalidParams(message)) if message.contains("material name requires")));
}

/// Repeated identical names agree, and an unnamed foreign product still falls back to its Spec key.
#[test]
fn dielectric_product_identity_is_consistent_across_blocks() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let property = r#"<Property text="Synthetic laminate"/>"#;
    let block = format!("<Dielectric type=\"PRODUCT_NAME\">\n{property}\n</Dielectric>");
    assert!(xml.contains(&block));
    for repeated in [xml.replace(property, &property.repeat(2)), xml.replace(&block, &block.repeat(2))] {
        let imported = import(setup, &repeated, None).unwrap();
        assert_eq!(&imported.setup, setup);
        assert!(imported.reported_properties.is_empty());
    }
    let key = super::material_spec_id(setup.materials()[0].reference());
    let unnamed = xml.replace(&key, "external-stock").replace(&block, "");
    let imported = import(setup, &unnamed, None).unwrap();
    assert_eq!(imported.reported_properties.len(), 3);
    assert!(imported.reported_properties.iter().all(|p| p.material == "external-stock"));
    assert!(imported.setup.materials().iter().any(|m| m.name == "external-stock" && m.dielectric.is_empty()));
}

/// Interpret only recognized XML boolean spellings at both levels, including when thickness is missing.
#[test]
fn tolerance_basis_requires_a_recognized_boolean() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let doc = roxmltree::Document::parse(&xml).unwrap();
    for (element, field, thickness, expected_percent) in [("Stackup", "overallThickness", "1.2", 12_000), ("StackupLayer", "thickness", "0.04", 400)]
    {
        let node = doc.descendants().find(|node| node.tag_name().name() == element).unwrap();
        let start = xml.find(&format!("<{element} ")).unwrap();
        let end = start + xml[start..].find('>').unwrap();
        let original_thickness = format!(" {field}=\"{}\"", node.attribute(field).unwrap());
        let replace = |basis: &str, thickness: Option<&str>| {
            let mut tag = xml[start..end].to_owned();
            let thickness = thickness.map_or_else(String::new, |value| format!(" {field}=\"{value}\""));
            tag = tag.replacen(&original_thickness, &thickness, 1);
            let amount = if matches!(basis, "true" | "1") { "1" } else { "0.001" };
            for field in ["tolPlus", "tolMinus"] {
                tag = tag.replacen(&format!(" {field}=\"{}\"", node.attribute(field).unwrap()), &format!(" {field}=\"{amount}\""), 1);
            }
            if basis != "absent" {
                tag.push_str(&format!(" tolPercent=\"{basis}\""));
            }
            let mut changed = xml.clone();
            changed.replace_range(start..end, &tag);
            changed
        };
        for (basis, expected) in [("absent", 1000), ("false", 1000), ("0", 1000), ("true", expected_percent), ("1", expected_percent)] {
            let result = import(setup, &replace(basis, Some(thickness)), None).unwrap();
            let normalized = serde_json::to_value(result.setup).unwrap();
            let actual = if element == "Stackup" {
                &normalized["stackup"]["finished_thickness_tolerance_nm"]
            } else {
                &normalized["stackup"]["strata"][0]["thickness_tolerance_nm"]
            };
            assert_eq!(actual.as_i64(), Some(expected), "{element}, {basis}");
        }
        for invalid in ["", "maybe", "FALSE"] {
            for raw_thickness in [Some(thickness), None] {
                assert!(
                    matches!(import(setup, &replace(invalid, raw_thickness), None), Err(CommandError::InvalidParams(message)) if message.contains("unsupported IPC-2581 tolPercent")),
                    "{element}, {invalid:?}"
                );
            }
        }
    }
}

/// Multiple uniform stacks require explicit selection; no plausible first stack is adopted.
#[test]
fn multiple_stacks_require_an_unambiguous_selection() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let start = xml.find("<Stackup ").unwrap();
    let end = xml.find("</Stackup>").unwrap() + "</Stackup>".len();
    let additional = xml[start..end].replacen("name=\"stackup\"", "name=\"alternate\"", 1);
    let xml = xml.replacen("</CadData>", &format!("{additional}</CadData>"), 1);
    assert!(matches!(import(setup, &xml, None), Err(CommandError::InvalidParams(message)) if message.contains("select exactly one")));
    assert_eq!(&import(setup, &xml, Some("alternate")).unwrap().setup, setup);
    assert!(matches!(import(setup, &xml, Some("absent")), Err(CommandError::InvalidParams(message)) if message.contains("select exactly one")));
}

/// Sequence is used only when unambiguous; missing or duplicate sequence retains document order.
#[test]
fn sequence_order_and_document_order_fallback_are_explicit() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    for (changed, warning) in [
        (xml.replacen("sequence=\"1\"", "sequence=\"2\"", 1), "duplicate stack sequence"),
        (xml.replacen("sequence=\"1\"", "", 1), "missing stack sequence"),
    ] {
        let imported = import(setup, &changed, None).unwrap();
        assert_eq!(&imported.setup, setup);
        assert!(imported.warnings.iter().any(|w| w.contains(warning)));
    }
    let entries: Vec<_> = xml
        .match_indices("<StackupLayer ")
        .map(|(start, _)| {
            let end = start + xml[start..].find("</StackupLayer>").unwrap() + "</StackupLayer>".len();
            start..end
        })
        .collect();
    let reversed: String = entries.iter().rev().map(|range| &xml[range.clone()]).collect();
    let range = entries.first().unwrap().start..entries.last().unwrap().end;
    let mut shuffled = xml.clone();
    shuffled.replace_range(range, &reversed);
    assert_eq!(&import(setup, &shuffled, None).unwrap().setup, setup);
}

/// Foreign vocabulary cannot provide a required container, and duplicate definitions are ambiguous.
#[test]
fn foreign_containers_and_duplicate_definitions_are_refused() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let foreign = xml.replace("<Ecad ", "<Ecad xmlns=\"urn:unrelated\" ");
    assert!(
        matches!(import(setup, &foreign, None), Err(CommandError::InvalidParams(message)) if message.contains("required IPC-2581 stack container is missing"))
    );
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let layer = doc.descendants().find(|n| n.tag_name().name() == "Layer").unwrap();
    let start = xml.find("<Layer ").unwrap();
    let end = start + xml[start..].find("/>").unwrap() + 2;
    let duplicate = xml.replacen("</CadData>", &format!("{}</CadData>", &xml[start..end]), 1);
    assert!(matches!(import(setup, &duplicate, None), Err(CommandError::InvalidParams(message)) if message.contains("duplicate")));
    let name = layer.attribute("name").unwrap();
    let unresolved = xml.replacen(&format!("layerOrGroupRef=\"{name}\""), "layerOrGroupRef=\"absent\"", 1);
    assert!(matches!(import(setup, &unresolved, None), Err(CommandError::InvalidParams(message)) if message.contains("unresolved")));
}

/// Missing or zero thickness at either stackup or layer level warns when symmetric absolute
/// tolerance is discarded instead of storing tolerance without a thickness.
#[test]
fn tolerance_without_known_thickness_warns_for_stackup_and_layers() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let doc = roxmltree::Document::parse(&xml).unwrap();
    for (element, field) in [("Stackup", "overallThickness"), ("StackupLayer", "thickness")] {
        let node = doc.descendants().find(|node| node.tag_name().name() == element).unwrap();
        let start = xml.find(&format!("<{element} ")).unwrap();
        let end = start + xml[start..].find('>').unwrap();
        let original = format!(" {field}=\"{}\"", node.attribute(field).unwrap());
        let zero = format!(" {field}=\"0\"");
        for replacement in ["", zero.as_str()] {
            let mut changed = xml.clone();
            let updated_tag = xml[start..end].replacen(&original, replacement, 1);
            changed.replace_range(start..end, &updated_tag);
            let imported = import(setup, &changed, None).unwrap();
            assert!(
                imported.warnings.iter().any(|w| w == "tolerance without a known thickness is not stored"),
                "{element}, {replacement:?}, warnings: {:?}",
                imported.warnings
            );
            let normalized = serde_json::to_value(&imported.setup).unwrap();
            if element == "Stackup" {
                assert!(normalized["stackup"]["finished_thickness_nm"].is_null());
                assert!(normalized["stackup"]["finished_thickness_tolerance_nm"].is_null());
            } else {
                assert!(normalized["stackup"]["strata"][0]["thickness_nm"].is_null());
                assert!(normalized["stackup"]["strata"][0]["thickness_tolerance_nm"].is_null());
            }
        }
    }
}

/// Foreign dielectrics with matching thickness never inherit legacy material labels or native
/// glass constructions from an existing dielectric slot.
#[test]
fn foreign_dielectrics_do_not_inherit_legacy_material_or_glass_construction() {
    let session = fixture();
    let base = session.project().unwrap().board_setup().unwrap();
    let outer_ids = match (&base.stackup().strata[0], base.stackup().strata.last().unwrap()) {
        (Stratum::Copper { layer: top, .. }, Stratum::Copper { layer: bottom, .. }) => [*top, *bottom],
        _ => panic!("expected outer copper strata"),
    };
    let mat_a = Material::new("Laminate A".into()).unwrap();
    let mat_b = Material::new("Laminate B".into()).unwrap();
    let setup_with_dielectric = |dielectric: Stratum| -> BoardSetup {
        let mut value = serde_json::to_value(base).unwrap();
        let layers: Vec<_> =
            base.layers().iter().filter(|layer| layer.purpose != LayerPurpose::Copper || outer_ids.contains(&layer.id)).cloned().collect();
        value["materials"] = json!([mat_a.clone(), mat_b.clone()]);
        value["layers"] = json!(layers);
        value["stackup"]["layer_groups"] = json!([]);
        value["stackup"]["strata"] = json!([base.stackup().strata[0].clone(), dielectric, base.stackup().strata.last().unwrap().clone()]);
        serde_json::from_value(value).unwrap()
    };
    let legacy = setup_with_dielectric(Stratum::Dielectric {
        id: uuid::Uuid::from_u128(0xdead_beef_0001),
        material: Some("Old Legacy FR4".into()),
        construction: None,
        thickness_nm: Some(1_000_000),
        thickness_tolerance_nm: None,
    });
    for function in ["DIELBASE", "DIELPREG"] {
        let xml = format!(
            r#"<IPC-2581 xmlns="http://webstds.ipc.org/2581" revision="C">
            <Ecad name="b"><CadHeader units="MILLIMETER">
              <Spec name="S_ROGERS"><Dielectric type="PRODUCT_NAME"><Property text="Rogers 4350B"/></Dielectric></Spec>
            </CadHeader><CadData>
              <Layer name="F.Cu" layerFunction="SIGNAL" side="TOP" polarity="POSITIVE"/>
              <Layer name="D1" layerFunction="{function}" side="INTERNAL" polarity="POSITIVE"/>
              <Layer name="B.Cu" layerFunction="SIGNAL" side="BOTTOM" polarity="POSITIVE"/>
              <Stackup name="s" overallThickness="1.07" whereMeasured="OTHER" stackupStatus="PROPOSED">
                <StackupGroup name="g" thickness="1.07">
                  <StackupLayer layerOrGroupRef="F.Cu" thickness="0.035" sequence="1"/>
                  <StackupLayer layerOrGroupRef="D1" thickness="1" sequence="2"><SpecRef id="S_ROGERS"/></StackupLayer>
                  <StackupLayer layerOrGroupRef="B.Cu" thickness="0.035" sequence="3"/>
                </StackupGroup>
              </Stackup>
            </CadData></Ecad></IPC-2581>"#
        );
        let imported = import(&legacy, &xml, None).unwrap();
        match &imported.setup.stackup().strata[1] {
            Stratum::Dielectric { material, construction, thickness_nm, thickness_tolerance_nm, .. } => {
                assert_eq!(*material, None, "{function} must not keep legacy material label");
                assert_eq!(*construction, None, "{function} must not invent construction");
                assert_eq!(*thickness_nm, Some(1_000_000));
                assert_eq!(*thickness_tolerance_nm, None);
            }
            other => panic!("expected dielectric stratum for {function}, got {other:?}"),
        }
    }

    let core_without_material = setup_with_dielectric(Stratum::Dielectric {
        id: uuid::Uuid::from_u128(0xdead_beef_0002),
        material: Some("Old FR4".into()),
        construction: Some(Construction::Core { material: None, glass_construction: Some("7628".into()) }),
        thickness_nm: Some(1_000_000),
        thickness_tolerance_nm: None,
    });
    let exact_a = format!("material-{}-r{}", mat_a.id, mat_a.revision);
    let exact_b = format!("material-{}-r{}", mat_b.id, mat_b.revision);
    let exact_specs = format!(
        r#"<Spec name="{exact_a}"><Dielectric type="PRODUCT_NAME"><Property text="Laminate A"/></Dielectric></Spec>
           <Spec name="{exact_b}"><Dielectric type="PRODUCT_NAME"><Property text="Laminate B"/></Dielectric></Spec>"#
    );
    let foreign_specs = r#"<Spec name="S1"><Dielectric type="PRODUCT_NAME"><Property text="Foreign A"/></Dielectric></Spec>
        <Spec name="S2"><Dielectric type="PRODUCT_NAME"><Property text="Foreign B"/></Dielectric></Spec>"#;
    for (label, specs, id_a, id_b) in [("foreign", foreign_specs, "S1", "S2"), ("exact", exact_specs.as_str(), exact_a.as_str(), exact_b.as_str())] {
        let xml = format!(
            r#"<IPC-2581 xmlns="http://webstds.ipc.org/2581" revision="C">
            <Ecad name="b"><CadHeader units="MILLIMETER">{specs}</CadHeader><CadData>
              <Layer name="F.Cu" layerFunction="SIGNAL" side="TOP" polarity="POSITIVE"/>
              <Layer name="D1" layerFunction="DIELCORE" side="INTERNAL" polarity="POSITIVE"/>
              <Layer name="B.Cu" layerFunction="SIGNAL" side="BOTTOM" polarity="POSITIVE"/>
              <Stackup name="s" overallThickness="1.07" whereMeasured="OTHER" stackupStatus="PROPOSED">
                <StackupGroup name="g" thickness="1.07">
                  <StackupLayer layerOrGroupRef="F.Cu" thickness="0.035" sequence="1"/>
                  <StackupLayer layerOrGroupRef="D1" thickness="1" sequence="2">
                    <SpecRef id="{id_a}"/><SpecRef id="{id_b}"/>
                  </StackupLayer>
                  <StackupLayer layerOrGroupRef="B.Cu" thickness="0.035" sequence="3"/>
                </StackupGroup>
              </Stackup>
            </CadData></Ecad></IPC-2581>"#
        );
        let imported = import(&core_without_material, &xml, None).unwrap();
        assert!(imported.warnings.iter().any(|w| w.contains("multiple dielectric material specifications")));
        match &imported.setup.stackup().strata[1] {
            Stratum::Dielectric { material, construction, thickness_nm, thickness_tolerance_nm, .. } => {
                assert_eq!(*material, None, "multi-spec {label} DIELCORE must not keep old label");
                assert_eq!(
                    *construction,
                    Some(Construction::Core { material: None, glass_construction: None }),
                    "multi-spec {label} DIELCORE must not keep old glass_construction"
                );
                assert_eq!(*thickness_nm, Some(1_000_000));
                assert_eq!(*thickness_tolerance_nm, None);
            }
            other => panic!("expected dielectric stratum for {label}, got {other:?}"),
        }
    }
}

/// Equal dimensions and empty reference lists do not identify a gap. A pinned material can still
/// attach to a replacement core, but neither glass details nor an old ply recipe travel with it.
#[test]
fn native_dielectric_details_require_the_same_gap_and_both_copper_boundaries() {
    let session = fixture();
    let base = session.project().unwrap().board_setup().unwrap();
    for material in [None, Some(base.materials()[0].reference())] {
        let core = Construction::Core { material, glass_construction: Some("7628".into()) };
        let mut ply = PrepregPly::new().unwrap();
        ply.material = material;
        ply.glass_style = Some("1080".into());
        ply.resin_content_ppm = Some(550_000);
        let prepreg = Construction::Prepreg { plies: vec![ply] };
        for (stock, expected) in [(core, Some(Construction::Core { material, glass_construction: None })), (prepreg, None)] {
            let mut value = json!(base);
            let gap = &mut value["stackup"]["strata"][1];
            gap["material"] = json!("Old FR4");
            gap["construction"] = json!(stock);
            let setup: BoardSetup = serde_json::from_value(value).unwrap();
            let xml = export(&setup, "2026-01-01T00:00:00Z").unwrap().xml;
            assert_eq!(import(&setup, &xml, None).unwrap().setup, setup);
            let top = xml.replace("\"Top\"", "\"New top\"");
            let inner = xml.replace("\"Inner 1\"", "\"New inner\"");
            let both = top.replace("\"Inner 1\"", "\"New inner\"");
            for changed in [top, inner, both, xml.replace("dielectric-1", "D1")] {
                let imported = import(&setup, &changed, None).unwrap();
                let gap = &imported.setup.stackup().strata[1];
                let Stratum::Dielectric { material, construction, thickness_nm, thickness_tolerance_nm, .. } = gap else {
                    panic!("expected a dielectric gap");
                };
                assert_eq!(*material, None);
                assert_eq!(*construction, expected);
                assert_eq!(*thickness_nm, Some(200_003));
                assert_eq!(*thickness_tolerance_nm, Some(1001));
            }
        }
    }
}

/// Authored front and back solder mask entries survive an unchanged own round-trip, but are
/// cleared when importing a changed/foreign stack or an XML containing a skipped coating layer.
#[test]
fn solder_mask_is_preserved_on_own_round_trip_and_cleared_on_changed_or_coated_import() {
    let mut session = fixture();
    let mut setup_json = json!(session.project().unwrap().board_setup().unwrap());
    setup_json["stackup"]["front_solder_mask"] =
        json!({"thickness_nm": 25_000, "dk_millionths": 3_800_000, "df_millionths": 20_000, "material": "Front Mask"});
    setup_json["stackup"]["back_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_600_000, "material": "Back Mask"});
    session.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup_json, "expected_revision": session.revision()})).unwrap();
    let setup = session.project().unwrap().board_setup().unwrap();
    assert!(setup.stackup().front_solder_mask.is_some());
    assert!(setup.stackup().back_solder_mask.is_some());

    // Unchanged own round-trip preserves both solder mask entries.
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let own = import(setup, &xml, None).unwrap();
    assert_eq!(own.setup, *setup);

    // Changed laminate stack clears both solder mask entries rather than carrying old coating data.
    let changed_xml = xml.replacen("thickness=\"0.035001\"", "thickness=\"0.036001\"", 1);
    let changed = import(setup, &changed_xml, None).unwrap();
    assert_eq!(changed.setup.stackup().front_solder_mask, None);
    assert_eq!(changed.setup.stackup().back_solder_mask, None);

    // Skipped surface coating entry clears existing solder mask even when laminate strata match,
    // and emits the accurate warning.
    let coated_xml = xml
        .replacen("<Stackup ", "<Layer name=\"F.Mask\" layerFunction=\"SOLDERMASK\" side=\"TOP\" polarity=\"POSITIVE\"/><Stackup ", 1)
        .replacen("<StackupLayer ", "<StackupLayer layerOrGroupRef=\"F.Mask\" thickness=\"0.020\" sequence=\"0\"/><StackupLayer ", 1);
    let coated = import(setup, &coated_xml, None).unwrap();
    assert_eq!(coated.setup.stackup().front_solder_mask, None);
    assert_eq!(coated.setup.stackup().back_solder_mask, None);
    assert!(coated.warnings.iter().any(|w| w == "surface coating data is not imported by IPC-2581 stackup exchange"));
}

/// Selected stackup group names participate in layerOrGroupRef resolution so collisions and group
/// targets are refused instead of silently choosing a layer, while unselected stacks stay isolated.
#[test]
fn stackup_group_name_collisions_and_group_references_are_refused() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let first_ref = doc.descendants().find(|n| n.tag_name().name() == "StackupLayer").unwrap().attribute("layerOrGroupRef").unwrap();

    let colliding = xml.replacen("name=\"laminate\"", &format!("name=\"{first_ref}\""), 1);
    assert!(
        matches!(import(setup, &colliding, None), Err(CommandError::InvalidParams(message)) if message.contains("ambiguous between layer and stackup group"))
    );

    let group_ref = xml.replacen(&format!("layerOrGroupRef=\"{first_ref}\""), "layerOrGroupRef=\"laminate\"", 1);
    assert!(
        matches!(import(setup, &group_ref, None), Err(CommandError::InvalidParams(message)) if message.contains("stackup group references are not supported"))
    );

    let duplicate_group = xml.replacen("</Stackup>", "<StackupGroup name=\"laminate\" thickness=\"0\"/></Stackup>", 1);
    assert!(matches!(import(setup, &duplicate_group, None), Err(CommandError::InvalidParams(message)) if message.contains("duplicate")));

    let unnamed_group = xml.replacen(" name=\"laminate\"", "", 1);
    assert!(matches!(import(setup, &unnamed_group, None), Err(CommandError::InvalidParams(message)) if message.contains("identity is missing")));

    let start = xml.find("<Stackup ").unwrap();
    let end = xml.find("</Stackup>").unwrap() + "</Stackup>".len();
    let other_stack =
        xml[start..end].replacen("name=\"stackup\"", "name=\"alternate\"", 1).replacen("name=\"laminate\"", &format!("name=\"{first_ref}\""), 1);
    let multi = xml.replacen("</CadData>", &format!("{other_stack}</CadData>"), 1);
    assert_eq!(&import(setup, &multi, Some("stackup")).unwrap().setup, setup);
}

/// Only finished-board measurement bases populate finished thickness and tolerance; metal-to-metal,
/// laminate-only and missing bases leave both unknown with warnings, and invalid bases are refused.
#[test]
fn where_measured_basis_controls_finished_thickness_import() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;

    let mut unspecified_json = json!(setup);
    unspecified_json["stackup"].as_object_mut().unwrap().remove("finished_thickness_nm");
    unspecified_json["stackup"].as_object_mut().unwrap().remove("finished_thickness_tolerance_nm");
    let unspecified: BoardSetup = serde_json::from_value(unspecified_json).unwrap();

    // Complete laminate with whereMeasured="METAL", nonzero overallThickness and symmetric zero tolerance.
    let metal_xml = xml
        .replacen("whereMeasured=\"OTHER\"", "whereMeasured=\"METAL\"", 1)
        .replacen("tolPlus=\"0.100001\"", "tolPlus=\"0.000000\"", 1)
        .replacen("tolMinus=\"0.100001\"", "tolMinus=\"0.000000\"", 1);
    for base in [setup, &unspecified] {
        let imported = import(base, &metal_xml, None).unwrap();
        assert_eq!(imported.setup.stackup().finished_thickness_nm, None);
        assert_eq!(imported.setup.stackup().finished_thickness_tolerance_nm, None);
        assert_eq!(imported.setup.stackup().strata, base.stackup().strata);
        assert!(imported.warnings.iter().any(|w| w.contains("metal-to-metal overallThickness is not finished board thickness")));
    }

    let laminate_xml = xml.replacen("whereMeasured=\"OTHER\"", "whereMeasured=\"LAMINATE\"", 1);
    let laminate = import(setup, &laminate_xml, None).unwrap();
    assert_eq!(laminate.setup.stackup().finished_thickness_nm, None);
    assert_eq!(laminate.setup.stackup().finished_thickness_tolerance_nm, None);
    assert!(laminate.warnings.iter().any(|w| w.contains("laminate-only overallThickness is not finished board thickness")));

    let missing_basis_xml = xml.replacen(" whereMeasured=\"OTHER\"", "", 1);
    let missing_basis = import(setup, &missing_basis_xml, None).unwrap();
    assert_eq!(missing_basis.setup.stackup().finished_thickness_nm, None);
    assert_eq!(missing_basis.setup.stackup().finished_thickness_tolerance_nm, None);
    assert!(missing_basis.warnings.iter().any(|w| w.contains("missing stackup whereMeasured basis")));

    let mask_xml = xml.replacen("whereMeasured=\"OTHER\"", "whereMeasured=\"MASK\"", 1);
    let mask = import(setup, &mask_xml, None).unwrap();
    assert_eq!(mask.setup, *setup);
    assert_eq!(mask.setup.stackup().finished_thickness_nm, Some(1_210_021));
    assert_eq!(mask.setup.stackup().finished_thickness_tolerance_nm, Some(100_001));

    let own = import(setup, &xml, None).unwrap();
    assert_eq!(own.setup, *setup);

    for bad_basis in ["UNKNOWN", "", "metal"] {
        let invalid_xml = xml.replacen("whereMeasured=\"OTHER\"", &format!("whereMeasured=\"{bad_basis}\""), 1);
        assert!(
            matches!(import(setup, &invalid_xml, None), Err(CommandError::InvalidParams(message)) if message.contains("unsupported IPC-2581 stackup whereMeasured value")),
            "{bad_basis:?}"
        );
    }

    let bad_metal_thickness = metal_xml.replacen("overallThickness=\"1.210021\"", "overallThickness=\"-1\"", 1);
    assert!(matches!(import(setup, &bad_metal_thickness, None), Err(CommandError::InvalidParams(message)) if message.contains("cannot be negative")));
}

/// Explicit copper Layer/@side declarations (TOP, BOTTOM, INTERNAL) must agree with the resolved
/// stack order after sequence sorting or document-order fallback.
#[test]
fn copper_layer_side_conflicts_with_resolved_stack_order_are_refused() {
    let session = fixture();
    let setup = session.project().unwrap().board_setup().unwrap();
    let xml = export(setup, "2026-01-01T00:00:00Z").unwrap().xml;

    // Swapping sequence 1 and 11 puts BOTTOM at position 0 and TOP at the last position.
    let swapped_outer = xml.replacen("sequence=\"1\"", "sequence=\"__TMP__\"", 1).replacen("sequence=\"11\"", "sequence=\"1\"", 1).replacen(
        "sequence=\"__TMP__\"",
        "sequence=\"11\"",
        1,
    );
    assert!(
        matches!(import(setup, &swapped_outer, None), Err(CommandError::InvalidParams(message)) if message.contains("copper layer side contradicts stack order"))
    );

    // Swapping sequence 1 and 3 puts an INTERNAL layer at TOP and a TOP layer at INTERNAL.
    let swapped_internal = xml.replacen("sequence=\"1\"", "sequence=\"__TMP__\"", 1).replacen("sequence=\"3\"", "sequence=\"1\"", 1).replacen(
        "sequence=\"__TMP__\"",
        "sequence=\"3\"",
        1,
    );
    assert!(
        matches!(import(setup, &swapped_internal, None), Err(CommandError::InvalidParams(message)) if message.contains("copper layer side contradicts stack order"))
    );

    // Reversed entries with intact sequence attributes sort back into valid TOP..BOTTOM order.
    let entries: Vec<_> = xml
        .match_indices("<StackupLayer ")
        .map(|(start, _)| {
            let end = start + xml[start..].find("</StackupLayer>").unwrap() + "</StackupLayer>".len();
            start..end
        })
        .collect();
    let reversed: String = entries.iter().rev().map(|range| &xml[range.clone()]).collect();
    let range = entries.first().unwrap().start..entries.last().unwrap().end;
    let mut shuffled = xml.clone();
    shuffled.replace_range(range, &reversed);
    assert_eq!(&import(setup, &shuffled, None).unwrap().setup, setup);

    // Reversed entries falling back to document order (missing or duplicate sequence) contradict TOP/BOTTOM.
    for fallback in [shuffled.replacen("sequence=\"11\"", "", 1), shuffled.replacen("sequence=\"11\"", "sequence=\"10\"", 1)] {
        assert!(
            matches!(import(setup, &fallback, None), Err(CommandError::InvalidParams(message)) if message.contains("copper layer side contradicts stack order"))
        );
    }
}

/// Unmapped copper fields (`base_copper.thickness_nm` and `thickness_basis`) are preserved only on
/// an unchanged own export at the same ordinal with the writer's `copper-{position}` specification
/// and matching `FINISHED_HEIGHT`.
#[test]
fn unmapped_copper_fields_do_not_leak_across_foreign_or_moved_layers() {
    let session = fixture();
    let base_setup = session.project().unwrap().board_setup().unwrap();
    let Stratum::Copper { layer: top_id, .. } = base_setup.stackup().strata[0] else {
        panic!("expected front copper stratum");
    };
    assert_eq!(base_setup.layers().iter().find(|l| l.id == top_id).unwrap().name, "Top");

    let mut setup_json = json!(base_setup);
    setup_json["stackup"]["strata"][0]["base_copper"] = json!({"weight_milli_oz": 1001, "thickness_nm": 18_000});
    setup_json["stackup"]["strata"][0]["thickness_basis"] = json!("nominal");
    let (setup, _) = candidate_from_setup(Some(base_setup), setup_json).unwrap();
    let own_xml = export(&setup, "2026-01-01T00:00:00Z").unwrap().xml;

    // Positive control: unchanged own export/re-import preserves unmapped base copper thickness and basis.
    let roundtrip = import(&setup, &own_xml, None).unwrap();
    let Stratum::Copper { layer, base_copper: Some(base), thickness_basis, .. } = &roundtrip.setup.stackup().strata[0] else {
        panic!("expected front copper stratum");
    };
    assert_eq!(*layer, top_id);
    assert_eq!(base.weight_milli_oz, Some(1001));
    assert_eq!(base.thickness_nm, Some(18_000));
    assert_eq!(*thickness_basis, Some(ThicknessBasis::Nominal));

    // Foreign Spec key with equal mapped fields (UUID, ordinal, thickness, tolerance, role, weight)
    // must not inherit unmapped base_copper.thickness_nm or thickness_basis.
    let foreign_spec = own_xml.replacen("<Spec name=\"copper-0\">", "<Spec name=\"foreign-cu\">", 1).replacen(
        "<SpecRef id=\"copper-0\"/>",
        "<SpecRef id=\"foreign-cu\"/>",
        1,
    );
    assert_ne!(foreign_spec, own_xml);
    let imported = import(&setup, &foreign_spec, None).unwrap();
    let Stratum::Copper { layer, base_copper: Some(base), thickness_basis, .. } = &imported.setup.stackup().strata[0] else {
        panic!("expected front copper stratum");
    };
    assert_eq!(*layer, top_id);
    assert_eq!(base.weight_milli_oz, Some(1001));
    assert_eq!(base.thickness_nm, None);
    assert_eq!(*thickness_basis, None);

    // Same-key (`copper-0`) Spec with mismatched FINISHED_HEIGHT and equal mapped fields must not
    // inherit unmapped base_copper.thickness_nm or thickness_basis.
    let marker = "<Spec name=\"copper-0\">";
    let (prefix, suffix) = own_xml.split_once(marker).unwrap();
    let mismatched_height = format!("{prefix}{marker}{}", suffix.replacen("value=\"0.035001\"", "value=\"0.036000\"", 1));
    assert_ne!(mismatched_height, own_xml);
    let imported = import(&setup, &mismatched_height, None).unwrap();
    let Stratum::Copper { layer, base_copper: Some(base), thickness_basis, .. } = &imported.setup.stackup().strata[0] else {
        panic!("expected front copper stratum");
    };
    assert_eq!(*layer, top_id);
    assert_eq!(base.weight_milli_oz, Some(1001));
    assert_eq!(base.thickness_nm, None);
    assert_eq!(*thickness_basis, None);

    // Foreign copper layer without SpecRef when weight_milli_oz is absent on both sides (all mapped
    // fields equal) must not inherit unmapped base_copper.thickness_nm or thickness_basis.
    let mut no_weight_json = json!(&setup);
    no_weight_json["stackup"]["strata"][0]["base_copper"] = json!({"thickness_nm": 18_000});
    let (no_weight, _) = candidate_from_setup(Some(&setup), no_weight_json).unwrap();
    let no_weight_xml = export(&no_weight, "2026-01-01T00:00:00Z").unwrap().xml;
    let foreign_no_spec = no_weight_xml.replacen("<SpecRef id=\"copper-0\"/>", "", 1);
    assert_ne!(foreign_no_spec, no_weight_xml);
    let imported = import(&no_weight, &foreign_no_spec, None).unwrap();
    let Stratum::Copper { layer, base_copper, thickness_basis, .. } = &imported.setup.stackup().strata[0] else {
        panic!("expected front copper stratum");
    };
    assert_eq!(*layer, top_id);
    assert!(base_copper.is_none());
    assert_eq!(*thickness_basis, None);

    // Foreign copper layer with unspecified thickness/tolerance on the same "Top" UUID and equal
    // mapped fields (role=signal, weight=None) must not inherit unmapped base_copper.thickness_nm.
    let mut unspecified_json = json!(&setup);
    let front = unspecified_json["stackup"]["strata"][0].as_object_mut().unwrap();
    front.remove("thickness_nm");
    front.remove("thickness_tolerance_nm");
    front.remove("thickness_basis");
    front.insert("base_copper".into(), json!({"thickness_nm": 18_000}));
    let (unspecified, _) = candidate_from_setup(Some(&setup), unspecified_json).unwrap();
    let foreign_unspecified = r#"<IPC-2581 xmlns="http://webstds.ipc.org/2581" revision="C">
      <Ecad name="b"><CadHeader units="MILLIMETER"/><CadData>
        <Layer name="Top" layerFunction="SIGNAL" side="TOP"/>
        <Layer name="core" layerFunction="DIELCORE" side="INTERNAL"/>
        <Layer name="Bottom" layerFunction="SIGNAL" side="BOTTOM"/>
        <Stackup name="s" whereMeasured="METAL" overallThickness="1.0">
          <StackupGroup name="g">
            <StackupLayer layerOrGroupRef="Top" sequence="1"/>
            <StackupLayer layerOrGroupRef="core" sequence="2" thickness="0.9"/>
            <StackupLayer layerOrGroupRef="Bottom" sequence="3" thickness="0.035"/>
          </StackupGroup>
        </Stackup>
      </CadData></Ecad>
    </IPC-2581>"#;
    let imported = import(&unspecified, foreign_unspecified, None).unwrap();
    let Stratum::Copper { layer, base_copper, thickness_basis, .. } = &imported.setup.stackup().strata[0] else {
        panic!("expected front copper stratum");
    };
    assert_eq!(*layer, top_id);
    assert!(base_copper.is_none());
    assert_eq!(*thickness_basis, None);

    // Copper layer "Top" moved to a different stack ordinal with equal mapped fields (same UUID,
    // thickness, tolerance, role, weight) must not inherit unmapped fields from ordinal 0.
    let moved_xml = r#"<IPC-2581 xmlns="http://webstds.ipc.org/2581" revision="C">
      <Ecad name="b"><CadHeader units="MILLIMETER">
        <Spec name="copper-2"><Conductor type="FINISHED_HEIGHT"><Property value="0.035001" unit="MM"/></Conductor>
          <Conductor type="WEIGHT"><Property value="1.001" unit="OZ/SQ-FT"/></Conductor></Spec>
      </CadHeader><CadData>
        <Layer name="TopNew" layerFunction="SIGNAL" side="TOP"/>
        <Layer name="d1" layerFunction="DIELCORE" side="INTERNAL"/>
        <Layer name="Top" layerFunction="SIGNAL" side="INTERNAL"/>
        <Layer name="d2" layerFunction="DIELCORE" side="INTERNAL"/>
        <Layer name="Bottom" layerFunction="SIGNAL" side="BOTTOM"/>
        <Stackup name="s" whereMeasured="OTHER" overallThickness="1.210021" tolPlus="0.100001" tolMinus="0.100001">
          <StackupGroup name="g">
            <StackupLayer layerOrGroupRef="TopNew" sequence="1" thickness="0.035" tolPlus="0.005" tolMinus="0.005"/>
            <StackupLayer layerOrGroupRef="d1" sequence="2" thickness="0.5" tolPlus="0.05" tolMinus="0.05"/>
            <StackupLayer layerOrGroupRef="Top" sequence="3" thickness="0.035001" tolPlus="0.0001" tolMinus="0.0001">
              <SpecRef id="copper-2"/>
            </StackupLayer>
            <StackupLayer layerOrGroupRef="d2" sequence="4" thickness="0.5" tolPlus="0.05" tolMinus="0.05"/>
            <StackupLayer layerOrGroupRef="Bottom" sequence="5" thickness="0.035" tolPlus="0.005" tolMinus="0.005"/>
          </StackupGroup>
        </Stackup>
      </CadData></Ecad>
    </IPC-2581>"#;
    let moved = import(&setup, moved_xml, None).unwrap();
    let Stratum::Copper { layer, base_copper, thickness_basis, .. } = &moved.setup.stackup().strata[2] else {
        panic!("expected moved copper stratum");
    };
    assert_eq!(*layer, top_id);
    assert_eq!(base_copper.as_ref().and_then(|b| b.thickness_nm), None);
    assert_eq!(base_copper.as_ref().and_then(|b| b.weight_milli_oz), Some(1001));
    assert_eq!(*thickness_basis, None);
}

/// Foreign imports whose normalized strata structurally equal the current stack (e.g. two-layer
/// Top/Bottom with `construction: None` and zero tolerances) must still clear unmapped stack-level
/// fields (`declared_minimum_thickness_nm`, `front_solder_mask`, `back_solder_mask`), whereas an
/// unchanged own export preserves all three.
#[test]
fn foreign_equal_strata_clear_unmapped_stack_fields_while_own_export_preserves_them() {
    let mut session = crate::Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let base = session.project().unwrap().board_setup().unwrap();

    let mut setup_json = json!(base);
    setup_json["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][0]["thickness_tolerance_nm"] = json!(0);
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(1_530_000);
    setup_json["stackup"]["strata"][1]["thickness_tolerance_nm"] = json!(0);
    setup_json["stackup"]["strata"][2]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][2]["thickness_tolerance_nm"] = json!(0);
    setup_json["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    setup_json["stackup"]["finished_thickness_tolerance_nm"] = json!(100_000);
    setup_json["stackup"]["declared_minimum_thickness_nm"] = json!(1_590_000);
    setup_json["stackup"]["front_solder_mask"] = json!({"thickness_nm": 25_000, "dk_millionths": 3_800_000, "material": "Front Mask"});
    setup_json["stackup"]["back_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_600_000, "material": "Back Mask"});
    let (two_layer, _) = candidate_from_setup(Some(base), setup_json.clone()).unwrap();
    assert!(matches!(two_layer.stackup().strata[1], Stratum::Dielectric { construction: None, .. }));

    let foreign_xml = r#"<IPC-2581 xmlns="http://webstds.ipc.org/2581" revision="C">
      <Ecad name="b"><CadHeader units="MILLIMETER"/><CadData>
        <Layer name="Top" layerFunction="CONDUCTOR" side="TOP"/>
        <Layer name="dielectric-1" layerFunction="DIELPREG" side="INTERNAL"/>
        <Layer name="Bottom" layerFunction="CONDUCTOR" side="BOTTOM"/>
        <Stackup name="s" whereMeasured="OTHER" overallThickness="1.6" tolPlus="0.1" tolMinus="0.1">
          <StackupGroup name="g">
            <StackupLayer layerOrGroupRef="Top" sequence="1" thickness="0.035" tolPlus="0" tolMinus="0"/>
            <StackupLayer layerOrGroupRef="dielectric-1" sequence="2" thickness="1.53" tolPlus="0" tolMinus="0"/>
            <StackupLayer layerOrGroupRef="Bottom" sequence="3" thickness="0.035" tolPlus="0" tolMinus="0"/>
          </StackupGroup>
        </Stackup>
      </CadData></Ecad>
    </IPC-2581>"#;
    let foreign = import(&two_layer, foreign_xml, None).unwrap();
    // Normalized strata and finished dimensions match structurally, yet the input is foreign.
    assert_eq!(foreign.setup.stackup().strata, two_layer.stackup().strata);
    assert_eq!(foreign.setup.stackup().finished_thickness_nm, Some(1_600_000));
    assert_eq!(foreign.setup.stackup().finished_thickness_tolerance_nm, Some(100_000));
    assert_eq!(foreign.setup.stackup().declared_minimum_thickness_nm, None);
    assert_eq!(foreign.setup.stackup().front_solder_mask, None);
    assert_eq!(foreign.setup.stackup().back_solder_mask, None);

    // An unchanged own export with specified dielectric construction preserves all three fields.
    setup_json["stackup"]["strata"][1]["construction"] = json!({"kind": "core"});
    let (exportable, _) = candidate_from_setup(Some(base), setup_json).unwrap();
    let own_xml = export(&exportable, "2026-01-01T00:00:00Z").unwrap().xml;
    let own = import(&exportable, &own_xml, None).unwrap();
    assert_eq!(own.setup, exportable);
    assert_eq!(own.setup.stackup().declared_minimum_thickness_nm, Some(1_590_000));
    assert_eq!(own.setup.stackup().front_solder_mask, exportable.stackup().front_solder_mask);
    assert_eq!(own.setup.stackup().back_solder_mask, exportable.stackup().back_solder_mask);

    // Removing one copper SpecRef still yields structurally equal strata, yet clears all three.
    let copper_foreign_xml = own_xml.replacen("<SpecRef id=\"copper-0\"/>", "", 1);
    let copper_foreign = import(&exportable, &copper_foreign_xml, None).unwrap();
    assert_eq!(copper_foreign.setup.stackup().strata, exportable.stackup().strata);
    assert_eq!(copper_foreign.setup.stackup().declared_minimum_thickness_nm, None);
    assert_eq!(copper_foreign.setup.stackup().front_solder_mask, None);
    assert_eq!(copper_foreign.setup.stackup().back_solder_mask, None);
}

/// Mixed copper maps directly. Changed layers and omitted entries must make losses explicit.
#[test]
fn mixed_copper_round_trips_and_changed_stacks_report_cleared_fields() {
    let session = fixture();
    let base = session.project().unwrap().board_setup().unwrap();
    let mut value = json!(base);
    let stack = &mut value["stackup"];
    stack["strata"][0]["role"] = json!("mixed");
    stack["strata"][0]["base_copper"]["thickness_nm"] = json!(18_000);
    stack["strata"][0]["thickness_basis"] = json!("nominal");
    stack["declared_minimum_thickness_nm"] = json!(1_110_020);
    for mask in ["front_solder_mask", "back_solder_mask"] {
        stack[mask] = json!({"thickness_nm": 25_000, "dk_millionths": 3_800_000});
    }
    let (setup, _) = candidate_from_setup(Some(base), value).unwrap();
    let exported = export(&setup, "2026-01-01T00:00:00Z").unwrap();
    assert!(!exported.unmapped_fields.iter().any(|field| field == "copper.role.mixed"));
    let xml = exported.xml;
    assert!(xml.contains("layerFunction=\"MIXED\""));
    let own = import(&setup, &xml, None).unwrap();
    assert_eq!(own.setup, setup);
    assert!(!own.warnings.iter().any(|w| w.contains("clears")));
    let changed = import(&setup, &xml.replace("MIXED", "CONDUCTOR"), None).unwrap();
    for field in ["foil thickness", "thickness basis", "copper role"] {
        assert!(changed.warnings.iter().any(|w| w.contains(field) && w.contains("Top")));
    }
    for function in ["SOLDERMASK", "COATINGNONCOND", "STIFFENER", "COATINGCOND"] {
        let extra = xml
            .replace("<Stackup ", &format!(r#"<Layer name="extra" layerFunction="{function}"/><Stackup "#))
            .replace("</StackupGroup>", r#"<StackupLayer layerOrGroupRef="extra" sequence="12"/></StackupGroup>"#);
        let imported = import(&setup, &extra, None).unwrap();
        let stack = imported.setup.stackup();
        assert!(stack.declared_minimum_thickness_nm.is_none() && stack.front_solder_mask.is_none() && stack.back_solder_mask.is_none());
        for field in ["declared minimum", "front solder mask", "back solder mask"] {
            assert!(imported.warnings.iter().any(|w| w.contains(field)));
        }
    }
}

/// `declared_minimum_thickness_nm` is retained only on an unchanged own round-trip with specified
/// finished thickness and tolerance; foreign, changed, or unspecified-finished imports clear it.
#[test]
fn declared_minimum_thickness_clears_on_foreign_changed_or_unspecified_imports() {
    let session = fixture();
    let base_setup = session.project().unwrap().board_setup().unwrap();
    let mut setup_json = json!(base_setup);
    setup_json["stackup"]["declared_minimum_thickness_nm"] = json!(1_110_020);
    let (setup, _) = candidate_from_setup(Some(base_setup), setup_json).unwrap();
    let own_xml = export(&setup, "2026-01-01T00:00:00Z").unwrap().xml;

    // Unchanged own round-trip preserves declared_minimum_thickness_nm.
    let roundtrip = import(&setup, &own_xml, None).unwrap();
    assert_eq!(roundtrip.setup.stackup().declared_minimum_thickness_nm, Some(1_110_020));

    // Current setup with finished_thickness_nm: None and declared_minimum_thickness_nm: Some(...)
    // must clear declared_minimum_thickness_nm when importing a foreign METAL or missing-basis stackup.
    let mut no_finished_json = json!(&setup);
    let stackup_obj = no_finished_json["stackup"].as_object_mut().unwrap();
    stackup_obj.remove("finished_thickness_nm");
    stackup_obj.remove("finished_thickness_tolerance_nm");
    let (no_finished, _) = candidate_from_setup(Some(&setup), no_finished_json).unwrap();
    assert_eq!(no_finished.stackup().finished_thickness_nm, None);
    assert_eq!(no_finished.stackup().declared_minimum_thickness_nm, Some(1_110_020));

    let metal_xml = own_xml.replacen("whereMeasured=\"OTHER\"", "whereMeasured=\"METAL\"", 1);
    let missing_basis_xml = own_xml.replacen(" whereMeasured=\"OTHER\"", "", 1);
    for foreign_xml in [&metal_xml, &missing_basis_xml] {
        let imported = import(&no_finished, foreign_xml, None).unwrap();
        assert_eq!(imported.setup.stackup().declared_minimum_thickness_nm, None);
    }

    // Changed strata with matching finished thickness and tolerance must clear declared_minimum_thickness_nm.
    let changed_strata_xml = own_xml.replacen("thickness=\"0.035001\"", "thickness=\"0.036\"", 1);
    let changed_strata = import(&setup, &changed_strata_xml, None).unwrap();
    assert_eq!(changed_strata.setup.stackup().finished_thickness_nm, setup.stackup().finished_thickness_nm);
    assert_eq!(changed_strata.setup.stackup().declared_minimum_thickness_nm, None);

    // Skipped surface coating with matching finished thickness and tolerance must clear declared_minimum_thickness_nm.
    let with_mask_xml = own_xml
        .replacen(
            "<Stackup ",
            "<Layer name=\"TopMask\" layerFunction=\"SOLDERMASK\" side=\"TOP\" polarity=\"POSITIVE\"/><Stackup ",
            1,
        )
        .replacen(
            "<StackupLayer thickness=\"0.035001\"",
            "<StackupLayer thickness=\"0.015\" tolPlus=\"0.005\" tolMinus=\"0.005\" layerOrGroupRef=\"TopMask\" sequence=\"0\"/><StackupLayer thickness=\"0.035001\"",
            1,
        );
    let with_mask = import(&setup, &with_mask_xml, None).unwrap();
    assert_eq!(with_mask.setup.stackup().finished_thickness_nm, setup.stackup().finished_thickness_nm);
    assert_eq!(with_mask.setup.stackup().declared_minimum_thickness_nm, None);
}
