//! Stack-only revision C output. Element vocabulary follows the published schema;
//! interpretation of stack order and units follows interchange examples, not IPC prose.

use std::collections::BTreeSet;

use super::{Export, decimal::decimal, material_spec_id, xml::Xml};
use crate::{
    CommandError,
    board::{
        materials::{Construction, Material, MaterialRef, TgMethod},
        setup::{BoardSetup, CopperRole, Stratum},
    },
};

/// Export specified physical values without filling unknown schema-required dimensions with zero.
/// The caller supplies the file timestamp; this pure function performs no I/O and edits no setup.
pub(super) fn export(setup: &BoardSetup, timestamp: &str) -> Result<Export, CommandError> {
    timestamp_valid(timestamp)?;
    if setup.has_metal_base() {
        return Err(invalid("strict IPC-2581 stackup exchange does not support metal-base stacks"));
    }
    let stack = setup.stackup();
    let finished = known(stack.finished_thickness_nm, "finished board thickness")?;
    let tolerance = known(stack.finished_thickness_tolerance_nm, "finished board tolerance")?;
    let mut total = 0_i64;
    let mut total_tolerance = 0_i64;
    for stratum in &stack.strata {
        total += known(stratum.thickness_nm(), "stratum thickness")?;
        total_tolerance += known(stratum_tolerance(stratum), "stratum tolerance")?;
    }
    let mut xml = Xml::new();
    xml.tag("IPC-2581", &[("xmlns", "http://webstds.ipc.org/2581".into()), ("revision", "C".into())], false)?;
    xml.tag("Content", &[("roleRef", "sender".into())], false)?;
    xml.tag("FunctionMode", &[("mode", "STACKUP".into())], true)?;
    xml.tag("StepRef", &[("name", "stackup".into())], true)?;
    xml.end("Content")?;
    xml.tag("LogisticHeader", &[], false)?;
    xml.tag("Role", &[("id", "sender".into()), ("roleFunction", "SENDER".into())], true)?;
    xml.tag("Enterprise", &[("id", "exporter".into()), ("name", "PCBCraft".into()), ("code", "PCBCraft".into())], true)?;
    xml.tag("Person", &[("name", "PCBCraft exporter".into()), ("enterpriseRef", "exporter".into()), ("roleRef", "sender".into())], true)?;
    xml.end("LogisticHeader")?;
    xml.tag(
        "HistoryRecord",
        &[("number", "1".into()), ("origination", timestamp.into()), ("lastChange", timestamp.into()), ("software", "PCBCraft".into())],
        false,
    )?;
    xml.tag("FileRevision", &[("fileRevisionId", "1".into()), ("comment", "Stackup exchange".into())], false)?;
    xml.tag("SoftwarePackage", &[("name", "PCBCraft".into()), ("vendor", "PCBCraft".into()), ("revision", env!("CARGO_PKG_VERSION").into())], false)?;
    xml.tag("Certification", &[("certificationStatus", "ALPHA".into())], true)?;
    xml.end("SoftwarePackage")?;
    xml.end("FileRevision")?;
    xml.end("HistoryRecord")?;
    xml.tag("Ecad", &[("name", "stackup".into())], false)?;
    xml.tag("CadHeader", &[("units", "MILLIMETER".into())], false)?;
    let mut omitted = BTreeSet::new();
    for material in setup.materials() {
        material_spec(&mut xml, material, &mut omitted)?;
    }
    for (index, stratum) in stack.strata.iter().enumerate() {
        if let Stratum::Copper { thickness_nm, base_copper, thickness_basis, .. } = stratum {
            xml.tag("Spec", &[("name", format!("copper-{index}"))], false)?;
            property(
                &mut xml,
                "Conductor",
                "FINISHED_HEIGHT",
                &decimal(known(*thickness_nm, "finished copper thickness")?, 6),
                Some("MM"),
                None,
                None,
            )?;
            if let Some(base) = base_copper {
                if let Some(weight) = base.weight_milli_oz {
                    property(&mut xml, "Conductor", "WEIGHT", &decimal(i64::from(weight), 3), Some("OZ/SQ-FT"), None, None)?;
                }
                if base.thickness_nm.is_some() {
                    omitted.insert("copper.base_copper.thickness_nm".into());
                }
            }
            if thickness_basis.is_some() {
                omitted.insert("copper.thickness_basis".into());
            }
            xml.end("Spec")?;
        }
    }
    xml.end("CadHeader")?;
    xml.tag("CadData", &[], false)?;
    let mut layer_names = Vec::with_capacity(stack.strata.len());
    let mut emitted_names = BTreeSet::new();
    for (index, stratum) in stack.strata.iter().enumerate() {
        let (name, function, side) = match stratum {
            Stratum::Copper { layer, role, .. } => {
                let layer = setup.layers().iter().find(|l| l.id == *layer).ok_or_else(|| invalid("stack copper layer is missing"))?;
                let function = match role {
                    Some(CopperRole::Signal) => "SIGNAL",
                    Some(CopperRole::Plane) => "PLANE",
                    Some(CopperRole::Mixed) => "MIXED",
                    None => "CONDUCTOR",
                };
                let side = if index == 0 {
                    "TOP"
                } else if index + 1 == stack.strata.len() {
                    "BOTTOM"
                } else {
                    "INTERNAL"
                };
                (layer.name.clone(), function, side)
            }
            Stratum::Dielectric { construction, .. } => {
                let function = match construction {
                    Some(Construction::Prepreg { .. }) => "DIELPREG",
                    Some(Construction::Core { .. }) => "DIELCORE",
                    None => return Err(invalid("strict IPC-2581 export requires specified core or prepreg construction")),
                };
                (dielectric_name(setup, index), function, "INTERNAL")
            }
            Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. } => {
                return Err(invalid("strict IPC-2581 stackup exchange does not support metal-base stacks"));
            }
        };
        if name.matches(':').count() > 1 {
            return Err(invalid("layer name cannot be represented as an IPC-2581 qualified name"));
        }
        if !emitted_names.insert(name.clone()) {
            return Err(invalid("duplicate IPC-2581 stack layer name"));
        }
        layer_names.push(name.clone());
        xml.tag("Layer", &[("name", name), ("layerFunction", function.into()), ("side", side.into()), ("polarity", "POSITIVE".into())], true)?;
    }
    let mut attributes = dimensions("overallThickness", finished, tolerance);
    attributes.extend([("name", "stackup".into()), ("whereMeasured", "OTHER".into()), ("stackupStatus", "PROPOSED".into())]);
    xml.tag("Stackup", &attributes, false)?;
    let mut attributes = dimensions("thickness", total, total_tolerance);
    attributes.push(("name", group_name(&emitted_names)));
    xml.tag("StackupGroup", &attributes, false)?;
    for (index, (stratum, name)) in stack.strata.iter().zip(layer_names).enumerate() {
        let mut attributes =
            dimensions("thickness", known(stratum.thickness_nm(), "stratum thickness")?, known(stratum_tolerance(stratum), "stratum tolerance")?);
        attributes.extend([("layerOrGroupRef", name), ("sequence", (index + 1).to_string())]);
        xml.tag("StackupLayer", &attributes, false)?;
        match stratum {
            Stratum::Copper { .. } => xml.tag("SpecRef", &[("id", format!("copper-{index}"))], true)?,
            Stratum::Dielectric { material, construction, .. } => {
                if material.is_some() {
                    omitted.insert("dielectric.material_label".into());
                }
                let refs = material_refs(construction.as_ref());
                if refs.len() > 1 {
                    omitted.insert("dielectric.construction.multiple_materials".into());
                }
                for reference in refs {
                    xml.tag("SpecRef", &[("id", material_spec_id(reference))], true)?;
                }
                match construction {
                    Some(Construction::Prepreg { .. }) => {
                        omitted.insert("dielectric.construction.plies".into());
                    }
                    Some(Construction::Core { glass_construction: Some(_), .. }) => {
                        omitted.insert("dielectric.construction.glass_construction".into());
                    }
                    _ => {}
                }
            }
            Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. } => {
                return Err(invalid("strict IPC-2581 stackup exchange does not support metal-base stacks"));
            }
        }
        xml.end("StackupLayer")?;
    }
    xml.end("StackupGroup")?;
    xml.end("Stackup")?;
    xml.tag("Step", &[("name", "stackup".into()), ("type", "BOARD".into()), ("stackupRef", "stackup".into())], false)?;
    xml.tag("Datum", &[("x", "0".into()), ("y", "0".into())], true)?;
    xml.end("Step")?;
    xml.end("CadData")?;
    xml.end("Ecad")?;
    xml.end("IPC-2581")?;
    omitted.extend(["layer.id".into(), "dielectric.id".into(), "stackup.id".into()]);
    if !stack.layer_groups.is_empty() {
        omitted.insert("stackup.layer_groups".into());
    }
    if stack.declared_minimum_thickness_nm.is_some() {
        omitted.insert("stackup.declared_minimum_thickness_nm".into());
    }
    if stack.front_solder_mask.is_some() {
        omitted.insert("stackup.front_solder_mask".into());
    }
    if stack.back_solder_mask.is_some() {
        omitted.insert("stackup.back_solder_mask".into());
    }
    if setup.layers().len() != stack.strata.len().div_ceil(2) {
        omitted.insert("non_stack_layer_catalog".into());
    }
    Ok(Export { xml: xml.text, unmapped_fields: omitted.into_iter().collect() })
}

/// Generated dielectric names never collide with an authored copper layer name.
pub(super) fn dielectric_name(setup: &BoardSetup, index: usize) -> String {
    let mut name = format!("dielectric-{index}");
    while setup.layers().iter().any(|layer| layer.name == name) {
        name.push('-');
    }
    name
}

/// Generated stackup group name never collides with any emitted copper or dielectric layer name.
fn group_name(used: &BTreeSet<String>) -> String {
    let mut name = String::from("laminate");
    while used.contains(&name) {
        name.push('-');
    }
    name
}

/// Keep references ordered and unique without treating mixed ply materials as one effective material.
pub(super) fn material_refs(construction: Option<&Construction>) -> BTreeSet<MaterialRef> {
    match construction {
        Some(Construction::Core { material, .. }) => material.iter().copied().collect(),
        Some(Construction::Prepreg { plies }) => plies.iter().filter_map(|p| p.material).collect(),
        None => BTreeSet::new(),
    }
}

/// Emit material properties using standard vocabulary, and name metadata with no lossless mapping.
fn material_spec(xml: &mut Xml, material: &Material, omitted: &mut BTreeSet<String>) -> Result<(), CommandError> {
    xml.tag("Spec", &[("name", material_spec_id(material.reference()))], false)?;
    property(xml, "Dielectric", "PRODUCT_NAME", "", None, None, Some(&material.name))?;
    for report in &material.dielectric {
        if let Some(dk) = report.dk_millionths {
            property(xml, "Dielectric", "DIELECTRIC_CONSTANT", &decimal(i64::from(dk), 6), None, report.frequency_hz, None)?;
        }
        if let Some(df) = report.df_millionths {
            property(xml, "Dielectric", "LOSS_TANGENT", &decimal(i64::from(df), 6), None, report.frequency_hz, None)?;
        }
    }
    for report in &material.tg {
        let kind = match report.method {
            TgMethod::Dsc => "Tg_DSC",
            TgMethod::Dma => "Tg_DMA",
            TgMethod::Tma => "Tg_TMA",
        };
        property(xml, "Dielectric", kind, &decimal(report.temperature_milli_c, 3), Some("CELCIUS"), None, None)?;
    }
    omitted.extend(["material.revision".into(), "material.report_provenance_and_conditions".into()]);
    for (present, field) in [
        (material.family.is_some(), "family"),
        (material.manufacturer.is_some(), "manufacturer"),
        (material.product.is_some(), "product"),
        (material.source.is_some(), "source"),
        (!material.thermal_conductivity.is_empty(), "thermal_conductivity"),
        (!material.cte.is_empty(), "cte"),
        (!material.dielectric_strength.is_empty(), "dielectric_strength"),
        (!material.cti.is_empty(), "cti"),
    ] {
        if present {
            omitted.insert(format!("material.{field}"));
        }
    }
    xml.end("Spec")?;
    Ok(())
}

/// Emit one property and optional frequency in the schema's reference-value fields.
fn property(
    xml: &mut Xml,
    element: &str,
    kind: &str,
    value: &str,
    unit: Option<&str>,
    frequency: Option<u64>,
    text: Option<&str>,
) -> Result<(), CommandError> {
    xml.tag(element, &[("type", kind.into())], false)?;
    let mut attributes = Vec::new();
    if let Some(text) = text {
        attributes.push(("text", text.into()));
    } else {
        attributes.push(("value", value.into()));
    }
    if let Some(unit) = unit {
        attributes.push(("unit", unit.into()));
    }
    if let Some(frequency) = frequency {
        attributes.extend([("refValue", frequency.to_string()), ("refUnit", "Hz".into())]);
    }
    xml.tag("Property", &attributes, true)?;
    xml.end(element)?;
    Ok(())
}

/// Describe symmetric absolute millimeter bounds; zero tolerance here means explicitly specified zero.
fn dimensions(key: &'static str, value: i64, tolerance: i64) -> Vec<(&'static str, String)> {
    vec![(key, decimal(value, 6)), ("tolPlus", decimal(tolerance, 6)), ("tolMinus", decimal(tolerance, 6))]
}

/// Read the symmetric thickness tolerance a stratum records, `None` when it is not specified.
fn stratum_tolerance(stratum: &Stratum) -> Option<i64> {
    match stratum {
        Stratum::Copper { thickness_tolerance_nm, .. }
        | Stratum::Dielectric { thickness_tolerance_nm, .. }
        | Stratum::ThermalDielectric { thickness_tolerance_nm, .. }
        | Stratum::MetalBase { thickness_tolerance_nm, .. } => *thickness_tolerance_nm,
    }
}

/// Missing required values are a refusal, never a fabricated zero or an inferred nominal dimension.
fn known(value: Option<i64>, field: &str) -> Result<i64, CommandError> {
    value.ok_or_else(|| invalid(&format!("strict IPC-2581 export requires specified {field}")))
}

/// Accept a complete caller-supplied Gregorian UTC timestamp, including real calendar boundaries.
fn timestamp_valid(value: &str) -> Result<(), CommandError> {
    let invalid = || invalid("IPC-2581 export requires a valid YYYY-MM-DDTHH:MM:SSZ timestamp");
    let b = value.as_bytes();
    if b.len() != 20 || [4, 7].into_iter().any(|i| b[i] != b'-') || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return Err(invalid());
    }
    let number = |range: std::ops::Range<usize>| -> Result<u32, CommandError> {
        let slice = &b[range];
        if !slice.iter().all(u8::is_ascii_digit) {
            return Err(invalid());
        }
        Ok(slice.iter().fold(0, |n, b| n * 10 + u32::from(b - b'0')))
    };
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return Err(invalid()),
    };
    if year == 0 || day == 0 || day > max || number(11..13)? > 23 || number(14..16)? > 59 || number(17..19)? > 59 {
        return Err(invalid());
    }
    Ok(())
}

/// Keep source values and local paths out of refusals from this reusable exchange boundary.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}
