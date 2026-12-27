//! Bounded revision B/C stack reader. Non-stack data is ignored, not adopted or validated.

use super::{
    Import, ReportedProperty,
    decimal::{length_scale, scaled},
    material_spec_id,
    write::{dielectric_name, material_refs},
    xml::MAX_XML_BYTES,
};
use crate::{
    CommandError,
    board::{
        materials::{Construction, MAX_MATERIALS, Material, MaterialRef, Source, TgMethod, validate_name},
        setup::{
            BoardSetup, CopperRole, Layer, LayerPurpose, Side, Stratum,
            groups::{PrunedGroupMembership, candidate_from_setup},
        },
    },
};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Cap UTF-8 text duplicated across transient properties, independent of record count.
const MAX_REPORTED_NAME_BYTES: usize = 2 * 1024 * 1024;
const INTERCHANGE_DOCUMENT: &str = "IPC-2581 interchange";

/// Parsed material name and exact native identity, if its exported identity and properties agree.
#[derive(Clone, Copy)]
struct DielectricSpec<'a> {
    product: &'a str,
    exact: Option<MaterialRef>,
}

/// Read one uniform stack into a complete validated candidate and its pruning evidence, without changing a session.
/// Unqualified material values are reported, not stored; exactly matching existing sourced
/// reports retain their original definitions. Only a single-spec core can add a name-only
/// material. DTDs, ambiguous references, unsupported units and precision loss refuse rather
/// than supplying guessed physical context.
pub(super) fn import(current: &BoardSetup, text: &str, selected: Option<&str>) -> Result<(Import, Vec<PrunedGroupMembership>), CommandError> {
    if text.len() > MAX_XML_BYTES {
        return Err(invalid("IPC-2581 input exceeds the XML byte budget"));
    }
    if selected.is_some_and(|name| name.is_empty() || name.chars().count() > super::MAX_STACKUP_NAME_CHARS) {
        return Err(invalid("IPC-2581 stackup name must be 1 to 80 characters"));
    }
    let options = ParsingOptions { allow_dtd: false, nodes_limit: 250_000 };
    let malformed = |_| invalid("IPC-2581 input is not bounded, well-formed XML without a DTD");
    let retained;
    let doc = match Document::parse_with_options(text, options) {
        Ok(doc) => doc,
        Err(roxmltree::Error::NodesLimitReached) => {
            retained = super::step_filter::without_steps(text)?;
            Document::parse_with_options(&retained, options).map_err(malformed)?
        }
        Err(error) => return Err(malformed(error)),
    };
    let root = doc.root_element();
    if !tag(root, "IPC-2581") || !matches!(root.attribute("revision"), Some("B" | "C")) {
        return Err(invalid("IPC-2581 stack import supports revision B or C"));
    }
    let mut warnings = BTreeSet::new();
    if root.tag_name().namespace() != Some("http://webstds.ipc.org/2581") {
        warnings.insert("nonstandard or missing IPC-2581 namespace");
    }
    let ecad = one(root, "Ecad")?;
    let header = one(ecad, "CadHeader")?;
    let units = length_scale(header.attribute("units").ok_or_else(|| invalid("IPC-2581 CadHeader length units are required"))?)?;
    let data = one(ecad, "CadData")?;
    let stacks: Vec<_> = children(data, "Stackup").filter(|n| selected.is_none_or(|s| n.attribute("name") == Some(s))).collect();
    if stacks.len() != 1 {
        return Err(invalid("select exactly one IPC-2581 stackup"));
    }
    let stack = stacks[0];
    let catalog = index(children(data, "Layer"), "name")?;
    let specs = index(children(header, "Spec"), "name")?;
    let groups = index(children(stack, "StackupGroup"), "name")?;
    let mut entries = Vec::new();
    for group in children(stack, "StackupGroup") {
        entries.extend(children(group, "StackupLayer"));
    }
    if entries.is_empty() || entries.len() > 512 {
        return Err(invalid("IPC-2581 stack requires a bounded physical layer list"));
    }
    let mut order = Vec::new();
    for entry in &entries {
        order.push(entry.attribute("sequence").map(|s| scaled(s, 1)).transpose()?);
    }
    if order.iter().all(Option::is_some) {
        let mut seen = BTreeSet::new();
        if order.iter().any(|n| !seen.insert(*n)) {
            warnings.insert("duplicate stack sequence; document order retained");
        } else {
            entries.sort_by_key(|n| n.attribute("sequence").and_then(|s| scaled(s, 1).ok()));
        }
    } else {
        warnings.insert("missing stack sequence; document order retained");
    }
    let mut physical = Vec::new();
    let mut used = BTreeSet::new();
    let mut skipped_surface_coating = false;
    for entry in entries {
        let name = entry.attribute("layerOrGroupRef").ok_or_else(|| invalid("IPC-2581 stack layer reference is missing"))?;
        let layer = match (catalog.get(name), groups.get(name)) {
            (Some(_), Some(_)) => return Err(invalid("IPC-2581 stack layer reference is ambiguous between layer and stackup group")),
            (None, Some(_)) => return Err(invalid("IPC-2581 stackup group references are not supported")),
            (None, None) => return Err(invalid("IPC-2581 stack layer reference is unresolved")),
            (Some(layer), None) => *layer,
        };
        let function = layer.attribute("layerFunction").unwrap_or("");
        match function {
            "CONDUCTOR" | "SIGNAL" | "PLANE" | "MIXED" | "DIELCORE" | "DIELPREG" | "DIELBASE" => {
                if !used.insert(name) {
                    return Err(invalid("IPC-2581 physical layer is repeated"));
                }
                physical.push((entry, layer, function));
            }
            "SOLDERMASK" | "COATINGNONCOND" => {
                skipped_surface_coating = true;
                warnings.insert("surface coating data is not imported by IPC-2581 stackup exchange");
            }
            _ => {
                warnings.insert("unsupported non-laminate stack layer omitted");
            }
        }
    }
    if physical.len() < 3 || physical.len() > 127 {
        return Err(invalid("IPC-2581 uniform stack exceeds native physical layer limits"));
    }
    let mut layers: Vec<_> = current.layers().iter().filter(|l| l.purpose != LayerPurpose::Copper).cloned().collect();
    let mut materials = current.materials().to_vec();
    let mut material_map: BTreeMap<&str, DielectricSpec<'_>> = BTreeMap::new();
    let mut reported = Vec::new();
    let mut remaining_name_bytes = MAX_REPORTED_NAME_BYTES;
    let mut strata = Vec::new();
    let mut copper_weights = BTreeMap::new();
    // Copper identity follows the same exact name match used when constructing the new catalog.
    let same_boundary = |index: usize| {
        let Some(Stratum::Copper { layer, .. }) = current.stackup().strata.get(index) else {
            return false;
        };
        let name = physical.get(index).and_then(|(_, node, _)| node.attribute("name"));
        current.layers().iter().any(|old| old.id == *layer && Some(old.name.as_str()) == name)
    };
    for (position, (entry, layer, function)) in physical.iter().enumerate() {
        let name = layer.attribute("name").ok_or_else(|| invalid("IPC-2581 physical layer name is missing"))?;
        let thickness = dimension(*entry, "thickness", units, &mut warnings)?;
        let mut tolerance = tolerance(*entry, thickness, units, &mut warnings)?;
        if thickness.is_none() && tolerance.is_some() {
            warnings.insert("tolerance without a known thickness is not stored");
            tolerance = None;
        }
        let copper = matches!(*function, "CONDUCTOR" | "SIGNAL" | "PLANE" | "MIXED");
        if copper != (position % 2 == 0) {
            return Err(invalid("IPC-2581 native stack requires alternating copper and dielectric layers"));
        }
        if copper {
            let id = match current.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.name == name) {
                Some(old) => old.id,
                None => crate::fresh_id()?,
            };
            let side = if position == 0 {
                Some(Side::Front)
            } else if position + 1 == physical.len() {
                Some(Side::Back)
            } else {
                None
            };
            let expected_side = match side {
                Some(Side::Front) => "TOP",
                Some(Side::Back) => "BOTTOM",
                None => "INTERNAL",
            };
            if let Some(declared) = layer.attribute("side")
                && matches!(declared, "TOP" | "BOTTOM" | "INTERNAL")
                && declared != expected_side
            {
                return Err(invalid("IPC-2581 copper layer side contradicts stack order"));
            }
            layers.push(Layer { id, name: name.into(), purpose: LayerPurpose::Copper, side });
            let role = match *function {
                "SIGNAL" => Some(CopperRole::Signal),
                "PLANE" => Some(CopperRole::Plane),
                "MIXED" => Some(CopperRole::Mixed),
                _ => None,
            };
            let weight = copper_weight(*entry, &specs, &mut copper_weights)?;
            let base_copper = weight.map(|weight| crate::board::setup::BaseCopper { weight_milli_oz: Some(weight), thickness_nm: None });
            let candidate =
                Stratum::Copper { layer: id, thickness_nm: thickness, role, base_copper, thickness_tolerance_nm: tolerance, thickness_basis: None };
            let matching = match (current.stackup().strata.get(position), &candidate) {
                (
                    Some(
                        existing @ Stratum::Copper {
                            layer: a,
                            thickness_nm: Some(at),
                            role: ar,
                            base_copper: ab,
                            thickness_tolerance_nm: Some(ato),
                            ..
                        },
                    ),
                    Stratum::Copper { layer: b, thickness_nm: Some(bt), role: br, base_copper: bb, thickness_tolerance_nm: Some(bto), .. },
                ) if a == b
                    && at == bt
                    && ar == br
                    && ato == bto
                    && ab.as_ref().and_then(|x| x.weight_milli_oz) == bb.as_ref().and_then(|x| x.weight_milli_oz)
                    && own_copper_spec(*entry, position, *bt, &specs) =>
                {
                    Some(existing.clone())
                }
                _ => None,
            };
            strata.push(matching.unwrap_or(candidate));
        } else {
            let mut refs = Vec::new();
            for reference in children(*entry, "SpecRef") {
                let key = reference.attribute("id").ok_or_else(|| invalid("IPC-2581 material specification reference is missing"))?;
                if let Some(existing) = material_map.get(key) {
                    refs.push(*existing);
                    continue;
                }
                if material_map.len() >= MAX_MATERIALS {
                    return Err(invalid("IPC-2581 material references exceed native catalog limits"));
                }
                let spec = *specs.get(key).ok_or_else(|| invalid("IPC-2581 material specification reference is unresolved"))?;
                let mut products = children(spec, "Dielectric")
                    .filter(|n| n.attribute("type") == Some("PRODUCT_NAME"))
                    .flat_map(|n| children(n, "Property"))
                    .filter_map(|n| n.attribute("text"));
                let product = products.next().unwrap_or(key);
                if products.any(|other| other != product) {
                    return Err(invalid("conflicting IPC-2581 dielectric product names"));
                }
                validate_name(product).map_err(CommandError::InvalidParams)?;
                let properties = properties(spec)?;
                let matching = current
                    .materials()
                    .iter()
                    .find(|m| m.name == product && key == material_spec_id(m.reference()) && property_keys(m) == keys(&properties));
                if matching.is_none() && !properties.is_empty() {
                    if reported.len() + properties.len() > 8192 {
                        return Err(invalid("IPC-2581 material properties exceed the review budget"));
                    }
                    reserve_report_names(&mut remaining_name_bytes, product, properties.len())?;
                    warnings.insert("unqualified external Dk/Df/Tg values are reported, not stored");
                    for mut property in properties {
                        property.material = product.into();
                        reported.push(property);
                    }
                }
                let resolved = DielectricSpec { product, exact: matching.map(Material::reference) };
                material_map.insert(key, resolved);
                refs.push(resolved);
            }
            if refs.len() > 1 {
                warnings.insert("multiple dielectric material specifications remain separate; no effective material inferred");
            }
            let construction = match *function {
                "DIELCORE" => {
                    let material = match refs.as_slice() {
                        [spec] => Some(match spec.exact {
                            Some(reference) => reference,
                            None => interchange_material(&mut materials, spec.product)?,
                        }),
                        _ => None,
                    };
                    Some(Construction::Core { material, glass_construction: None })
                }
                "DIELPREG" => {
                    warnings.insert("prepreg ply count and stock data are unspecified; no new native ply recipe inferred");
                    None
                }
                _ => {
                    warnings.insert("generic dielectric has no specified native core/prepreg construction");
                    None
                }
            };
            let old = current.stackup().strata.get(position);
            let id = match old {
                Some(Stratum::Dielectric { id, .. }) => *id,
                _ => crate::fresh_id()?,
            };
            // Empty SpecRef lists alone say nothing about native glass, labels or ply recipes.
            // Retain those only for the same exported gap between the same ordered copper layers.
            if let Some(existing @ Stratum::Dielectric { thickness_nm, thickness_tolerance_nm, construction: Some(stock), .. }) = old
                && thickness.is_some()
                && thickness == *thickness_nm
                && tolerance.is_some()
                && tolerance == *thickness_tolerance_nm
                && name == dielectric_name(current, position)
                && same_boundary(position - 1)
                && same_boundary(position + 1)
                && same_stock(stock, function, &refs)
            {
                strata.push(existing.clone());
            } else {
                strata.push(Stratum::Dielectric { id, material: None, construction, thickness_nm: thickness, thickness_tolerance_nm: tolerance });
            }
        }
    }
    let mut candidate = json!(current);
    candidate["layers"] = json!(layers);
    candidate["materials"] = json!(materials);
    candidate["stackup"]["strata"] = json!(strata);
    for field in ["finished_thickness_nm", "finished_thickness_tolerance_nm"] {
        candidate["stackup"].as_object_mut().ok_or_else(|| invalid("missing setup stack"))?.remove(field);
    }
    match stack.attribute("whereMeasured") {
        Some("MASK" | "OTHER") => {
            let thickness = dimension(stack, "overallThickness", units, &mut warnings)?;
            let stack_tolerance = tolerance(stack, thickness, units, &mut warnings)?;
            if let Some(thickness) = thickness {
                candidate["stackup"]["finished_thickness_nm"] = json!(thickness);
                if let Some(tolerance) = stack_tolerance {
                    candidate["stackup"]["finished_thickness_tolerance_nm"] = json!(tolerance);
                }
            } else if stack_tolerance.is_some() {
                warnings.insert("tolerance without a known thickness is not stored");
            }
        }
        Some(basis @ ("METAL" | "LAMINATE")) => {
            let mut ignored_warnings = BTreeSet::new();
            let thickness = dimension(stack, "overallThickness", units, &mut ignored_warnings)?;
            let _ = tolerance(stack, thickness, units, &mut ignored_warnings)?;
            warnings.insert(if basis == "METAL" {
                "metal-to-metal overallThickness is not finished board thickness; finished thickness and tolerance left unknown"
            } else {
                "laminate-only overallThickness is not finished board thickness; finished thickness and tolerance left unknown"
            });
        }
        None => {
            let mut ignored_warnings = BTreeSet::new();
            let thickness = dimension(stack, "overallThickness", units, &mut ignored_warnings)?;
            let _ = tolerance(stack, thickness, units, &mut ignored_warnings)?;
            warnings.insert("missing stackup whereMeasured basis; finished thickness and tolerance left unknown");
        }
        Some(_) => return Err(invalid("unsupported IPC-2581 stackup whereMeasured value")),
    }
    let finished_changed = candidate["stackup"]["finished_thickness_nm"] != json!(current.stackup().finished_thickness_nm)
        || candidate["stackup"]["finished_thickness_tolerance_nm"] != json!(current.stackup().finished_thickness_tolerance_nm);
    if finished_changed
        || strata != current.stackup().strata
        || skipped_surface_coating
        || candidate["stackup"].get("finished_thickness_nm").is_none()
        || candidate["stackup"].get("finished_thickness_tolerance_nm").is_none()
    {
        candidate["stackup"].as_object_mut().ok_or_else(|| invalid("missing setup stack"))?.remove("declared_minimum_thickness_nm");
    }
    if finished_changed || strata != current.stackup().strata || skipped_surface_coating {
        let stackup = candidate["stackup"].as_object_mut().ok_or_else(|| invalid("missing setup stack"))?;
        stackup.remove("front_solder_mask");
        stackup.remove("back_solder_mask");
    }
    let (setup, pruned) = candidate_from_setup(Some(current), candidate)
        .map_err(|_| invalid("IPC-2581 candidate cannot be represented by the validated native stack"))?;
    warnings.insert("only uniform stack data is read; other IPC-2581 sections are ignored");
    Ok((Import { setup, warnings: warnings.into_iter().map(str::to_owned).collect(), reported_properties: reported }, pruned))
}

/// Resolve a single foreign core material without adding reports or reusing an authored definition by name.
fn interchange_material(materials: &mut Vec<Material>, product: &str) -> Result<MaterialRef, CommandError> {
    if let Some(existing) = materials.iter().find(|material| {
        material.name == product
            && material.family.is_none()
            && material.manufacturer.is_none()
            && material.product.is_none()
            && material.dielectric.is_empty()
            && material.tg.is_empty()
            && !material.has_thermal_or_insulation_reports()
            && material
                .source
                .as_ref()
                .is_some_and(|source| source.document == INTERCHANGE_DOCUMENT && source.revision.is_none() && source.locator.is_none())
    }) {
        return Ok(existing.reference());
    }
    if materials.len() >= MAX_MATERIALS {
        return Err(invalid("IPC-2581 candidate exceeds native material catalog limits"));
    }
    let mut material = Material::new(product.into())?;
    material.source = Some(Source { document: INTERCHANGE_DOCUMENT.into(), revision: None, locator: None });
    let reference = material.reference();
    materials.push(material);
    Ok(reference)
}

/// Charge every retained copy by its UTF-8 byte length before allocating those copies.
fn reserve_report_names(remaining: &mut usize, name: &str, copies: usize) -> Result<(), CommandError> {
    *remaining = name
        .len()
        .checked_mul(copies)
        .and_then(|bytes| remaining.checked_sub(bytes))
        .ok_or_else(|| invalid("IPC-2581 material name text exceeds the review budget"))?;
    Ok(())
}

/// Match elements within the document's namespace, so unrelated namespaces cannot supply stack data.
fn tag(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == node.document().root_element().tag_name().namespace()
}

/// Iterate only direct vocabulary children, never similarly named descendants of unrelated sections.
fn children<'a, 'input>(node: Node<'a, 'input>, name: &'a str) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children().filter(move |n| tag(*n, name))
}

/// Require one unambiguous container rather than choosing a plausible first definition.
fn one<'a, 'input>(node: Node<'a, 'input>, name: &'a str) -> Result<Node<'a, 'input>, CommandError> {
    let mut nodes = children(node, name);
    let result = nodes.next().ok_or_else(|| invalid("required IPC-2581 stack container is missing"))?;
    if nodes.next().is_some() {
        return Err(invalid("ambiguous IPC-2581 stack containers"));
    }
    Ok(result)
}

/// Index definitions once; duplicate identities cannot be resolved safely by a lenient reader.
fn index<'a, 'input>(nodes: impl Iterator<Item = Node<'a, 'input>>, attribute: &str) -> Result<BTreeMap<&'a str, Node<'a, 'input>>, CommandError> {
    let mut map = BTreeMap::new();
    for node in nodes {
        let key = node.attribute(attribute).ok_or_else(|| invalid("IPC-2581 definition identity is missing"))?;
        if map.insert(key, node).is_some() {
            return Err(invalid("duplicate IPC-2581 definition identity"));
        }
    }
    Ok(map)
}

/// Missing or zero physical thickness stays unknown, never a native zero sentinel.
fn dimension(node: Node<'_, '_>, field: &str, units: i64, warnings: &mut BTreeSet<&'static str>) -> Result<Option<i64>, CommandError> {
    let value = node.attribute(field).map(|s| scaled(s, units)).transpose()?;
    match value {
        None => {
            warnings.insert("required physical thickness is absent; native value left unknown");
            Ok(None)
        }
        Some(v) if v < 0 => Err(invalid("IPC-2581 physical thickness cannot be negative")),
        Some(0) => {
            warnings.insert("zero physical thickness cannot be stored as a native dimension; left unknown");
            Ok(None)
        }
        _ => Ok(value),
    }
}

/// Native tolerance is symmetric and absolute; unequal or unconvertible bounds are not guessed.
fn tolerance(node: Node<'_, '_>, thickness: Option<i64>, units: i64, warnings: &mut BTreeSet<&'static str>) -> Result<Option<i64>, CommandError> {
    let percent = match node.attribute("tolPercent") {
        None | Some("false" | "0") => false,
        Some("true" | "1") => true,
        Some(_) => return Err(invalid("unsupported IPC-2581 tolPercent value")),
    };
    let scale = if percent { 1_000_000 } else { units };
    let plus = node.attribute("tolPlus").map(|s| scaled(s, scale)).transpose()?;
    let minus = node.attribute("tolMinus").map(|s| scaled(s, scale)).transpose()?;
    if plus.is_some_and(|n| n < 0) || minus.is_some_and(|n| n < 0) {
        return Err(invalid("IPC-2581 tolerance cannot be negative"));
    }
    match (plus, minus) {
        (Some(a), Some(b)) if a == b => {
            if !percent {
                return Ok(Some(a));
            }
            if let Some(thickness) = thickness {
                let product = i128::from(thickness) * i128::from(a);
                if product % 100_000_000 == 0 {
                    return i64::try_from(product / 100_000_000).map(Some).map_err(|_| invalid("IPC-2581 tolerance exceeds native range"));
                }
            }
            warnings.insert("percentage tolerance cannot be represented exactly; native tolerance left unknown");
            Ok(None)
        }
        (None, None) => Ok(None),
        _ => {
            warnings.insert("missing or asymmetric tolerance cannot be stored as symmetric native tolerance");
            Ok(None)
        }
    }
}

/// Match the writer's exact exported copper specification (`copper-{position}`) and finished height
/// before preserving unmapped native copper fields (`base_copper.thickness_nm`, `thickness_basis`).
fn own_copper_spec(entry: Node<'_, '_>, position: usize, thickness_nm: i64, specs: &BTreeMap<&str, Node<'_, '_>>) -> bool {
    let expected = format!("copper-{position}");
    let mut refs = children(entry, "SpecRef");
    if refs.next().and_then(|r| r.attribute("id")) != Some(expected.as_str()) || refs.next().is_some() {
        return false;
    }
    let Some(spec) = specs.get(expected.as_str()) else {
        return false;
    };
    let mut heights =
        children(*spec, "Conductor").filter(|n| n.attribute("type") == Some("FINISHED_HEIGHT")).flat_map(|n| children(n, "Property"));
    let Some(property) = heights.next() else {
        return false;
    };
    heights.next().is_none()
        && property.attribute("unit") == Some("MM")
        && property.attribute("value").and_then(|v| scaled(v, 1_000_000).ok()) == Some(thickness_nm)
}

/// Combine explicitly stated foil weights, caching each immutable specification across references
/// and layers so repeated references cannot multiply scans of its properties.
fn copper_weight<'a, 'input>(
    entry: Node<'a, 'input>,
    specs: &BTreeMap<&str, Node<'a, 'input>>,
    cache: &mut BTreeMap<&'a str, Option<u32>>,
) -> Result<Option<u32>, CommandError> {
    let mut weight = None;
    for reference in children(entry, "SpecRef") {
        let key = reference.attribute("id").ok_or_else(|| invalid("IPC-2581 copper specification reference is missing"))?;
        let candidate = if let Some(value) = cache.get(key) {
            *value
        } else {
            let spec = *specs.get(key).ok_or_else(|| invalid("IPC-2581 copper specification reference is unresolved"))?;
            let value = spec_copper_weight(spec, weight)?;
            cache.insert(key, value);
            value
        };
        if let Some(value) = candidate {
            if weight.is_some_and(|w| w != value) {
                return Err(invalid("conflicting IPC-2581 copper weights"));
            }
            weight = Some(value);
        }
    }
    Ok(weight)
}

/// Read one specification's foil weight in ounces per square foot. Compare earlier references
/// before later property failures, preserving refusal order without caching their weight as this spec's.
fn spec_copper_weight(spec: Node<'_, '_>, previous: Option<u32>) -> Result<Option<u32>, CommandError> {
    let mut weight = None;
    for conductor in children(spec, "Conductor").filter(|n| n.attribute("type") == Some("WEIGHT")) {
        for property in children(conductor, "Property") {
            if property.attribute("unit") != Some("OZ/SQ-FT") {
                return Err(invalid("unsupported IPC-2581 copper weight unit"));
            }
            if let Some(value) = property.attribute("value") {
                let value = u32::try_from(scaled(value, 1000)?).map_err(|_| invalid("IPC-2581 copper weight exceeds native range"))?;
                if previous.is_some_and(|w| w != value) || weight.is_some_and(|w| w != value) {
                    return Err(invalid("conflicting IPC-2581 copper weights"));
                }
                weight = Some(value);
            }
        }
    }
    Ok(weight)
}

/// Extract exact material properties without inventing their missing native report basis.
fn properties(spec: Node<'_, '_>) -> Result<Vec<ReportedProperty>, CommandError> {
    let mut result = Vec::new();
    for kind in children(spec, "Dielectric") {
        let (quantity, unit, scale, method) = match kind.attribute("type") {
            Some("DIELECTRIC_CONSTANT") => ("dk", "millionths", 1_000_000, None),
            Some("LOSS_TANGENT") => ("df", "millionths", 1_000_000, None),
            Some("Tg_DSC") => ("tg", "milli_celsius", 1000, Some(TgMethod::Dsc)),
            Some("Tg_DMA") => ("tg", "milli_celsius", 1000, Some(TgMethod::Dma)),
            Some("Tg_TMA") => ("tg", "milli_celsius", 1000, Some(TgMethod::Tma)),
            _ => continue,
        };
        for property in children(kind, "Property") {
            if result.len() >= 8192 {
                return Err(invalid("IPC-2581 material properties exceed the review budget"));
            }
            if quantity == "tg" && property.attribute("unit") != Some("CELCIUS") {
                return Err(invalid("unsupported IPC-2581 glass transition temperature unit"));
            }
            if quantity != "tg" && property.attribute("unit").is_some() {
                return Err(invalid("unsupported IPC-2581 dimensionless material property unit"));
            }
            let frequency_hz = frequency(property)?;
            if let Some(value) = property.attribute("value") {
                result.push(ReportedProperty { material: String::new(), quantity, value: scaled(value, scale)?, unit, frequency_hz, method });
            }
        }
    }
    Ok(result)
}

/// Preserve only explicitly qualified frequency context; an unknown unit is not an absent frequency.
fn frequency(property: Node<'_, '_>) -> Result<Option<u64>, CommandError> {
    match (property.attribute("refValue"), property.attribute("refUnit")) {
        (None, None) => Ok(None),
        (Some(value), Some("Hz")) => {
            u64::try_from(scaled(value, 1)?).map(Some).map_err(|_| invalid("IPC-2581 material frequency cannot be negative"))
        }
        _ => Err(invalid("IPC-2581 material frequency requires an explicit value and supported Hz unit")),
    }
}

/// Compare only mapped physical properties; preserving an existing exact report never creates provenance.
fn keys(properties: &[ReportedProperty]) -> Vec<(&str, i64, Option<u64>, Option<TgMethod>)> {
    let mut result: Vec<_> = properties.iter().map(|p| (p.quantity, p.value, p.frequency_hz, p.method)).collect();
    result.sort();
    result
}

/// Project reports retain their full native source and conditions only when every mapped value agrees.
fn property_keys(material: &Material) -> Vec<(&str, i64, Option<u64>, Option<TgMethod>)> {
    let mut keys = Vec::new();
    for report in &material.dielectric {
        if let Some(n) = report.dk_millionths {
            keys.push(("dk", i64::from(n), report.frequency_hz, None));
        }
        if let Some(n) = report.df_millionths {
            keys.push(("df", i64::from(n), report.frequency_hz, None));
        }
    }
    for report in &material.tg {
        keys.push(("tg", report.temperature_milli_c, None, Some(report.method)));
    }
    keys.sort();
    keys
}

/// Match the writer's construction kind and distinct pinned references, not a guessed ply count.
fn same_stock(stock: &Construction, function: &str, refs: &[DielectricSpec<'_>]) -> bool {
    if !matches!((stock, function), (Construction::Core { .. }, "DIELCORE") | (Construction::Prepreg { .. }, "DIELPREG")) {
        return false;
    }
    let mut expected = material_refs(Some(stock));
    refs.len() == expected.len() && refs.iter().all(|spec| spec.exact.is_some_and(|key| expected.remove(&key)))
}

/// Refusals contain no input XML, private names, paths or parser excerpts.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Charge all copies in UTF-8 bytes across successive specs and leave a refused budget intact.
    #[test]
    fn report_name_budget_counts_utf8_bytes_across_materials() {
        let mut remaining = 7;
        reserve_report_names(&mut remaining, "板", 2).unwrap();
        assert_eq!(remaining, 1);
        assert!(
            matches!(reserve_report_names(&mut remaining, "é", 1), Err(CommandError::InvalidParams(message)) if message.contains("material name text exceeds the review budget"))
        );
        assert_eq!(remaining, 1);
        reserve_report_names(&mut remaining, "A", 1).unwrap();
        assert_eq!(remaining, 0);
    }

    /// Cached weights, including absence, are reused across duplicate references and layers.
    #[test]
    fn copper_specification_results_are_reused() {
        let session = super::super::tests::fixture();
        let setup = session.project().unwrap().board_setup().unwrap();
        let xml = super::super::export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
        let reference = "<SpecRef id=\"copper-0\"/>";
        let property = "<Property value=\"1.001\" unit=\"OZ/SQ-FT\"/>";
        assert!(xml.contains(reference) && xml.contains(property));
        let expanded =
            xml.replace(reference, &reference.repeat(512)).replace(property, &property.repeat(512)).replace("id=\"copper-2\"", "id=\"copper-0\"");
        assert!(expanded.len() < MAX_XML_BYTES);
        assert_eq!(&import(setup, &expanded, None).unwrap().0.setup, setup);
        for (xml, expected) in [(expanded.clone(), Some(1001)), (expanded.replace("type=\"WEIGHT\"", "type=\"UNMAPPED\""), None)] {
            let doc = Document::parse(&xml).unwrap();
            let header = one(one(doc.root_element(), "Ecad").unwrap(), "CadHeader").unwrap();
            let mut specs = index(children(header, "Spec"), "name").unwrap();
            let entries: Vec<_> = doc.descendants().filter(|n| tag(*n, "StackupLayer")).collect();
            let mut cache = BTreeMap::new();
            assert_eq!(copper_weight(entries[0], &specs, &mut cache).unwrap(), expected);
            assert_eq!(cache.len(), 1);
            assert_eq!(cache.get("copper-0"), Some(&expected));
            specs.remove("copper-0").unwrap();
            assert_eq!(copper_weight(entries[2], &specs, &mut cache).unwrap(), expected);
        }
    }

    /// Different referenced specifications still refuse conflicting foil weights after caching.
    #[test]
    fn cached_copper_specifications_preserve_conflict_refusals() {
        let session = super::super::tests::fixture();
        let setup = session.project().unwrap().board_setup().unwrap();
        let xml = super::super::export(setup, "2026-01-01T00:00:00Z").unwrap().xml;
        let marker = "<Spec name=\"copper-2\">";
        let (prefix, suffix) = xml.split_once(marker).unwrap();
        let changed = format!("{prefix}{marker}{}", suffix.replacen("value=\"1.001\"", "value=\"1.002\"", 1));
        let changed = changed.replace("<SpecRef id=\"copper-0\"/>", "<SpecRef id=\"copper-0\"/><SpecRef id=\"copper-2\"/>");
        let value = "<Property value=\"1.002\" unit=\"OZ/SQ-FT\"/>";
        let unsupported = "<Property value=\"1\" unit=\"UNSUPPORTED\"/>";
        assert!(changed.contains(value));
        for (xml, reason) in [
            (changed.clone(), "conflicting IPC-2581 copper weights"),
            (changed.replace(value, &format!("{value}{unsupported}")), "conflicting IPC-2581 copper weights"),
            (changed.replace(value, &format!("{unsupported}{value}")), "unsupported IPC-2581 copper weight unit"),
        ] {
            assert!(matches!(import(setup, &xml, None), Err(CommandError::InvalidParams(message)) if message.contains(reason)), "{reason}");
        }
    }
}
