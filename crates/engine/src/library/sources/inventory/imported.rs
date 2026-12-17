//! Read-only connections inferred from imported component assignments. These
//! never become part selections, change a pin, or enter the draft catalog.
use super::*;
use crate::library::parts::{Package, PartDefinition};
use sha2::{Digest, Sha256};

/// Fields and embedded model links for an imported component group.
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
    pub fn grouped_symbol(&self, key: &Key) -> bool {
        self.aliases.values().any(|k| k == key)
    }

    pub(super) fn group_symbols(&mut self) {
        let mut seen = BTreeMap::new();
        for (key, entry) in &self.entries {
            if key.kind != Kind::Symbol || self.project_collection(&key.library) != "Schematic symbols" {
                continue;
            }
            // Each sheet's library digest includes its other symbols.
            let mut body = entry.item.canonical.clone();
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

    pub(super) fn imported_components(&mut self, project: &Project) -> Result<(), String> {
        let mut library = "imported-parts".to_owned();
        while self.entries.keys().any(|k| k.library == library) {
            library.push('x');
        }
        let models: BTreeMap<_, _> = self
            .entries()
            .filter(|e| self.packaged_library.as_ref() == Some(&e.item.key.library))
            .filter_map(|e| Some((e.item.model()?.geometry.sha256.clone(), e.item.key.clone())))
            .collect();
        let mut footprints = BTreeMap::new();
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
            // Ignore placement IDs, UUIDs and designator layout. Keep
            // pad shapes, artwork, model transforms and terminal maps significant.
            let fp_digest = footprints
                .entry(assignment.key())
                .or_insert_with(|| {
                    let mut body = (*fp.as_ref()).clone();
                    if body.source.kind == "kicad-board" && body.library.starts_with("kicad-") {
                        body.id.clear();
                        body.source.locator.clear();
                        body.reference = None;
                        body.reference_offset = None;
                        body.fields.retain(|field| field.role != crate::board::user_artwork::FieldRole::Reference);
                    }
                    serde_json::to_vec(&body).map(Sha256::digest)
                })
                .as_ref()
                .map_err(|e| e.to_string())?;
            let mut digest = Sha256::new();
            digest.update(fp_digest);
            digest.update(
                serde_json::to_vec(&(&symbol_ref, &component.value, &fields, &assignment.mapping, &assignment.unconnected_pads))
                    .map_err(|e| e.to_string())?,
            );
            let part_id = format!("part-{}", &format!("{:x}", digest.finalize())[..32]);
            let part_key = Key { kind: Kind::Part, library: library.clone(), id: part_id.clone(), revision: 1 };
            if let Some(row) = self.entries.get_mut(&part_key) {
                row.used_by.insert(component.reference.clone());
                continue;
            }
            let mpn = fields
                .iter()
                .find(|(name, _)| {
                    matches!(name.to_ascii_lowercase().as_str(), "mpn" | "manuf. part #" | "manufacturer part number" | "manufacturer part #")
                })
                .map(|(_, v)| v.as_str());
            let name = match mpn {
                Some(n) if n != component.value => format!("{} · {n}", component.value),
                _ => format!("{} · {}", component.value, fp.name),
            };
            let package = Package {
                name: label(&fp.name),
                footprint: Reference { library: fp.library.clone(), id: fp.id.clone(), revision: fp.revision },
                mapping: assignment.mapping.iter().map(|(k, v)| (k.clone(), v.pads().to_vec())).collect(),
                unconnected_pads: assignment.unconnected_pads.clone(),
                model: None,
            };
            let mut part = PartDefinition {
                format: String::new(),
                library: library.clone(),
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
                }),
            );
            let links = crate::persistence::assets::footprint_models(fp).filter_map(|a| models.get(&a.sha256).cloned()).collect();
            self.imported_parts.insert(part_key, ImportedPart { fields, models: links });
            self.insert(Definition::Part(part), component.reference())?;
        }
        if !self.imported_parts.is_empty() {
            self.imported_collections.insert(library, "Parts");
        }
        Ok(())
    }
}
