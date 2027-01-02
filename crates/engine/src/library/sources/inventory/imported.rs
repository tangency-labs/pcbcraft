//! Infer the initial library records from imported assignments without changing instance pins.
use super::*;
use crate::board::user_artwork::{Artwork, Content, Field, FieldRole, TextStyle};
use crate::library::parts::{MANUFACTURER_PART_FORMAT, ManufacturerPart, Package, PartDefinition};
use sha2::{Digest, Sha256};

/// Fields and model references for an imported component group.
#[derive(Debug, Default)]
pub struct ImportedPart {
    pub fields: BTreeMap<String, String>,
    pub models: Vec<Key>,
}

fn label(text: &str) -> String {
    let mut chars = text.trim().chars().filter(|c| !c.is_control());
    let mut name = chars.by_ref().take(64).collect::<String>();
    if chars.next().is_some() {
        name.pop();
        name.push('…');
    }
    name.trim().to_owned()
}

impl Inventory {
    /// Additional details for a derived project row, never a published part.
    pub fn imported_part(&self, key: &Key) -> Option<&ImportedPart> {
        self.imported_parts.get(key)
    }

    /// The original addresses remain available to drafts and exact lookups.
    pub fn grouped_definition(&self, key: &Key) -> bool {
        self.aliases.values().any(|k| k == key)
    }

    pub(super) fn group_symbols(&mut self) {
        let mut seen = BTreeMap::new();
        for (key, entry) in &self.entries {
            if key.kind != Kind::Symbol || self.project_collection(&key.library) != "Schematic symbols" {
                continue;
            }
            // Each sheet's library digest includes its other symbols.
            let mut body = entry.item.canonical().clone();
            body["library"] = serde_json::Value::Null;
            let digest = Sha256::digest(body.to_string());
            if let Some(first) = seen.get(&digest) {
                self.aliases.insert(key.clone(), Key::clone(first));
            } else {
                seen.insert(digest, key.clone());
            }
        }
        for (alias, key) in &self.aliases {
            let refs = self.entries[alias].used_by.clone();
            if let Some(entry) = self.entries.get_mut(key) {
                entry.used_by.extend(refs);
            }
        }
    }

    pub(super) fn group_footprints(&mut self) -> Result<(), String> {
        let mut seen = BTreeMap::new();
        for (key, entry) in &self.entries {
            let Some(fp) = entry.item.footprint() else { continue };
            if fp.source.kind != "kicad-board" || !key.library.starts_with("kicad-") {
                continue;
            }
            let mut body = (*fp).clone();
            body.id.clear();
            body.source.locator.clear();
            body.reference = None;
            body.reference_offset = None;
            body.fields.retain(|f| f.role != FieldRole::Reference);
            upright_import_labels(&mut body.layer_artwork, &mut body.fields);
            // Drawing order can vary across placements of the same footprint.
            body.artwork.sort_by_cached_key(|a| serde_json::to_string(a).unwrap_or_default());
            let digest = Sha256::digest(serde_json::to_vec(&body).map_err(|e| e.to_string())?);
            if let Some(first) = seen.get(&digest) {
                self.aliases.insert(key.clone(), Key::clone(first));
            } else {
                seen.insert(digest, key.clone());
            }
        }
        for (alias, key) in &self.aliases {
            if key.kind == Kind::Footprint {
                let refs = self.entries[alias].used_by.clone();
                if let Some(entry) = self.entries.get_mut(key) {
                    entry.used_by.extend(refs);
                }
            }
        }
        Ok(())
    }

    /// Derive generic parts and model links for imported schematic components with a
    /// mapped footprint but no assigned part. Add a manufacturer record only when the
    /// purchasing fields identify one and it validates against the derived part.
    /// Skip missing footprints; propagate ID serialization, resolution and insertion errors.
    pub(super) fn imported_components(&mut self, project: &Project, library: &str) -> Result<(), String> {
        let models: BTreeMap<_, _> = self
            .entries()
            .filter(|e| e.item.key.library == library)
            .filter_map(|e| Some((e.item.model()?.geometry.sha256.clone(), e.item.key.clone())))
            .collect();
        if !self.imported_collections.values().any(|name| *name == "Schematic symbols") {
            return Ok(());
        }
        for (id, assignment) in project.effective_package_assignments() {
            let Some(component) = project.components.get(&id) else { continue };
            let symbol = &component.definition;
            if assignment.mapping.is_empty() || component.part.is_some() || self.project_collection(&symbol.library) != "Schematic symbols" {
                continue;
            }
            let Some(fp) = project.assignment_definition(&assignment.key()) else { continue };
            let key = Key { kind: Kind::Symbol, library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() };
            let key = self.aliases.get(&key).unwrap_or(&key);
            let symbol_ref = Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision };
            let fields: BTreeMap<_, _> = component.metadata.fields.values().map(|f| (f.name.clone(), f.value.clone())).collect();
            let fp_key = Key { kind: Kind::Footprint, library: fp.library.clone(), id: fp.id.clone(), revision: fp.revision };
            let fp_key = self.aliases.get(&fp_key).unwrap_or(&fp_key);
            let Some(fp) = self.item(fp_key).and_then(Item::footprint) else { continue };
            let footprint = Reference { library: fp.library.clone(), id: fp.id.clone(), revision: fp.revision };
            let identity = purchasing_identity(&fields);
            let generic_fields: BTreeMap<_, _> =
                fields.iter().filter(|(name, _)| identity.is_none() || !purchase_field(name)).map(|(k, v)| (k.clone(), v.clone())).collect();
            let part_id =
                derived_id("part", &(&symbol_ref, &footprint, &component.value, &generic_fields, &assignment.mapping, &assignment.unconnected_pads))?;
            let part_key = Key { kind: Kind::Part, library: library.to_owned(), id: part_id.clone(), revision: 1 };
            let name = format!("{} · {}", component.value, fp.name);
            let links: Vec<_> = super::step_bodies(&fp).filter_map(|a| models.get(&a.sha256)).collect::<BTreeSet<_>>().into_iter().cloned().collect();
            if let Some(row) = self.entries.get_mut(&part_key) {
                row.used_by.insert(component.reference.clone());
            } else {
                let package = Package {
                    name: label(&fp.name),
                    footprint,
                    mapping: assignment.mapping.iter().map(|(k, v)| (k.clone(), v.pads().to_vec())).collect(),
                    unconnected_pads: assignment.unconnected_pads.clone(),
                    model: None,
                };
                let mut part = PartDefinition {
                    format: String::new(),
                    library: library.to_owned(),
                    id: part_id,
                    revision: 1,
                    name: label(&name),
                    license: fp.license.clone(),
                    source: fp.source.clone(),
                    symbol: Some(symbol_ref),
                    category: None,
                    fixed_parameters: BTreeMap::new(),
                    packages: BTreeMap::from([("package".into(), package)]),
                    terminal_ratings: BTreeMap::new(),
                    capacitor_polarity: None,
                    description: None,
                    keywords: vec![],
                    links: vec![],
                };
                part.use_authored_format();
                let part = Arc::new(part);
                self.parts.insert(
                    part.reference(),
                    Arc::new(ResolvedPart {
                        definition: part.clone(),
                        symbol: self.item(key).and_then(Item::symbol),
                        category: None,
                        footprints: BTreeMap::from([("package".into(), fp.clone())]),
                        models: BTreeMap::new(),
                        reviewed_digest: None,
                    }),
                );
                self.imported_parts.insert(part_key.clone(), ImportedPart { fields: generic_fields, models: links.clone() });
                self.insert(Definition::Part(part), component.reference())?;
            }
            if let Some((manufacturer, mpn)) = identity {
                let reference = Reference { library: library.to_owned(), id: part_key.id, revision: 1 };
                let resolved = self.resolve_part(&reference)?;
                let record = ManufacturerPart {
                    format: MANUFACTURER_PART_FORMAT.into(),
                    library: library.to_owned(),
                    id: derived_id("order", &(&reference, &fields))?,
                    revision: 1,
                    name: label(&format!("{mpn} · {}", component.value)),
                    license: fp.license.clone(),
                    source: fp.source.clone(),
                    manufacturer: manufacturer.into(),
                    mpn: mpn.into(),
                    part: reference,
                    package: "package".into(),
                    datasheet: fields.get("Datasheet").filter(|s| crate::library::check_http_url("Datasheet", s, 2048).is_ok()).cloned(),
                    specifications: BTreeMap::new(),
                };
                if record.validate_part(resolved).is_ok() {
                    let key = Key { kind: Kind::ManufacturerPart, library: library.to_owned(), id: record.id.clone(), revision: 1 };
                    self.imported_parts.insert(key, ImportedPart { fields, models: links });
                    self.insert(Definition::ManufacturerPart(Arc::new(record)), component.reference())?;
                }
            }
        }
        Ok(())
    }
}

fn derived_id(prefix: &str, value: &impl serde::Serialize) -> Result<String, String> {
    let digest = Sha256::digest(serde_json::to_vec(value).map_err(|e| e.to_string())?);
    Ok(format!("{prefix}-{}", &format!("{digest:x}")[..32]))
}

fn purchase_field(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "manufacturer"
            | "manuf."
            | "mfr"
            | "mfr."
            | "mpn"
            | "manuf. part #"
            | "manufacturer part number"
            | "manufacturer part #"
            | "mfr part number"
            | "mfr part #"
    )
}

pub(super) fn purchasing_identity(fields: &BTreeMap<String, String>) -> Option<(&str, &str)> {
    let mut maker = None;
    let mut number = None;
    for (name, value) in fields {
        if !purchase_field(name) {
            continue;
        }
        let value = value.trim();
        if matches!(value.to_ascii_lowercase().as_str(), "" | "~" | "-" | "n/a" | "unknown") || value.chars().count() > 128 {
            return None;
        }
        let slot = if matches!(name.to_ascii_lowercase().as_str(), "manufacturer" | "manuf." | "mfr" | "mfr.") { &mut maker } else { &mut number };
        if slot.replace(value).is_some_and(|old| old != value) {
            return None;
        }
    }
    Some((maker?, number?))
}

/// Orient dynamic placement labels for a standalone KiCad footprint preview.
/// Board lettering and literal graphics keep their authored transforms.
pub fn upright_import_labels(artwork: &mut [Artwork], fields: &mut [Field]) {
    fn upright(style: &mut TextStyle) {
        use crate::{board::drawing::VerticalAlign, schematic::TextAlign};
        if style.rotation_mdeg > 90_000 && style.rotation_mdeg <= 270_000 {
            style.rotation_mdeg = (style.rotation_mdeg + 180_000) % 360_000;
            style.horizontal = match style.horizontal {
                Some(TextAlign::Start) => Some(TextAlign::End),
                Some(TextAlign::End) => Some(TextAlign::Start),
                other => other,
            };
            style.vertical = match style.vertical {
                Some(VerticalAlign::Top) => Some(VerticalAlign::Bottom),
                Some(VerticalAlign::Bottom) => Some(VerticalAlign::Top),
                other => other,
            };
        }
    }
    for field in fields {
        if (!field.visible || matches!(field.role, FieldRole::Reference | FieldRole::Value))
            && let Some(style) = &mut field.style
        {
            upright(style);
        }
    }
    for item in artwork {
        if let Artwork::Text { text, .. } = item
            && matches!(text.content, Content::Reference | Content::Value)
        {
            upright(&mut text.style);
        }
    }
}
