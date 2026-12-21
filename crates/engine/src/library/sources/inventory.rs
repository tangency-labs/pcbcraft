//! Project inventory of the exact native dependencies carried by one project.
use super::{Catalog, Definition, Item, Key, Kind, ResolvedPart, matches_pinned};
use crate::{Project, board::definition::FootprintDefinition, library::parts::Reference};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
mod imported;
mod local;
pub(crate) use local::LocalLibrary;
#[cfg(test)]
mod tests;
pub use imported::{ImportedPart, upright_import_labels};

/// One row per immutable address, with logical references deduplicated across units and uses.
#[derive(Clone, Debug)]
pub struct Entry {
    pub item: Item,
    pub used_by: BTreeSet<String>,
}

/// A disposable projection; it never loads sources or changes the project's pinned definitions.
#[derive(Debug, Default)]
pub struct Inventory {
    entries: BTreeMap<Key, Entry>,
    parts: BTreeMap<Reference, Arc<ResolvedPart>>,
    names: BTreeMap<String, String>,
    aliases: BTreeMap<Key, Key>,
    imported_parts: BTreeMap<Key, ImportedPart>,
    packaged_library: Option<String>,
    imported_collections: BTreeMap<String, &'static str>,
}

/// Model rows and part previews must follow the same footprint bindings, whether linked or embedded.
fn step_bodies(fp: &FootprintDefinition) -> impl Iterator<Item = &crate::board::footprint_assets::Asset> {
    fp.assets.iter().filter(|asset| {
        asset.media_type == crate::board::footprint_assets::MediaType::Step
            && fp.imported_body_models.iter().any(|body| body.asset.as_ref() == Some(&asset.id))
    })
}

impl Inventory {
    /// A temporary lookup for editing a project copy. The session and publication
    /// catalog never acquire these sources. Keep normal conflict quarantine.
    pub fn draft_catalog(&self, registered: &Catalog) -> Catalog {
        let mut catalog = registered.clone();
        catalog.fetched_parts.clear();
        if catalog.registered_index.is_none() {
            catalog.registered_index = Some(std::mem::take(&mut catalog.index));
        }
        let mut groups = BTreeMap::<String, Vec<Item>>::new();
        for entry in self.entries.values() {
            groups.entry(entry.item.key.library.clone()).or_default().push(entry.item.clone());
        }
        for (library, items) in groups {
            catalog.sources.insert(
                format!("project:{library}"),
                Arc::new(super::NativeSource {
                    name: self.library_name(&library).to_owned(),
                    library,
                    items,
                    license: String::new(),
                    assertions: Vec::new(),
                    problems: Vec::new(),
                    rejected: Vec::new(),
                    documents: Default::default(),
                    reference_images: Default::default(),
                    model_reader: None,
                    git: None,
                    git_history: Default::default(),
                }),
            );
        }
        catalog.rebuild_conflicts();
        catalog
    }

    /// Collect the same dependency closure as native Save, including unselected packages and
    /// accepted board history. Unreferenced definition-cache entries are deliberately excluded.
    pub fn from_project(project: &Project) -> Result<Self, String> {
        let mut inventory = Self::default();
        for library in project.local_library.owned_libraries() {
            inventory.imported_collections.insert(library.to_owned(), "KiCad import");
        }
        let categories = project.local_library.categories();
        for component in project.components() {
            let used_by = component.reference();
            inventory.insert(Definition::Symbol(component.definition.clone()), used_by)?;
            if let Some(selection) = &component.part {
                let resolved = &selection.resolved;
                inventory.parts.insert(resolved.definition.reference(), resolved.clone());
                inventory.insert(Definition::Part(resolved.definition.clone()), used_by)?;
                if let Some(category) = &resolved.category {
                    inventory.insert(Definition::Category(category.clone()), used_by)?;
                }
                for footprint in resolved.footprints.values() {
                    inventory.insert(Definition::Footprint(footprint.clone()), used_by)?;
                }
                for model in resolved.models.values() {
                    inventory.insert(Definition::Model(model.clone()), used_by)?;
                }
                if let Some(manufacturer) = &selection.manufacturer {
                    inventory.insert(Definition::ManufacturerPart(manufacturer.clone()), used_by)?;
                }
            }
            if let Some(binding) = &component.definition.category
                && let Some(category) = categories.get(&binding.definition)
                && binding.validate_category(category).is_ok()
            {
                inventory.insert(Definition::Category(category.clone()), used_by)?;
            }
        }
        for (assignments, definitions) in [
            (&project.schematic_packages.assignments, &project.schematic_packages.definitions),
            (&project.board.assignments, &project.board.definitions),
        ] {
            for assignment in assignments.values() {
                let definition = definitions.get(&assignment.key()).ok_or("Missing pinned package definition")?;
                let reference = project.components.get(&assignment.component).map(|component| component.reference()).unwrap_or("Board");
                inventory.insert(Definition::Footprint(definition.clone()), reference)?;
            }
        }
        for footprint in project.board.footprints() {
            if let Some(key) = footprint.key() {
                let definition = project.board.definitions.get(&key).ok_or("Missing pinned board footprint")?;
                let reference = footprint.reference_on(project).unwrap_or("Retained on board");
                inventory.insert(Definition::Footprint(definition.clone()), reference)?;
            }
        }
        if let Some(baseline) = &project.board.baseline {
            for key in baseline.package_keys() {
                let definition = project.board.definitions.get(&key).ok_or("Missing accepted board package")?;
                inventory.insert(Definition::Footprint(definition.clone()), "Accepted board history")?;
            }
        }
        Ok(inventory)
    }

    /// Combine placement pins, embedded models and project edits without registering external sources.
    ///
    /// # Errors
    /// Returns the inventory error if saved definitions conflict.
    pub fn for_browser(project: &Project) -> Result<Self, String> {
        let mut inventory = Self::from_project(project)?;
        inventory.validate_git_pins(&project.local_library)?;
        let mut library = "kicad-import".to_owned();
        let mut suffix = 0;
        while inventory.entries.keys().any(|key| key.library == library) {
            suffix += 1;
            library = format!("kicad-import-{suffix}");
        }
        let mut records = BTreeMap::new();
        let unused = BTreeSet::new();
        let pinned = inventory.entries().filter_map(|entry| Some((Ok(entry.item.footprint()?), &entry.used_by)));
        let retained = project.local_library.footprints().map(|fp| (fp, &unused));
        for (fp, used_by) in pinned.chain(retained) {
            let fp = fp?;
            for asset in step_bodies(&fp) {
                use crate::board::footprint_assets::Storage;
                let Some(size) = (match asset.storage {
                    Storage::Packaged => {
                        project.asset_payload(&asset.path).map(|b| b.len() as u64).or_else(|| project.local_library.packaged_size(&asset.sha256))
                    }
                    Storage::LibraryRelative => project.linked_model_size(&asset.sha256),
                }) else {
                    continue;
                };
                // Aliases of one file share a row and all their reference designators.
                let (_, refs) = records.entry(asset.sha256.clone()).or_insert_with(|| {
                    let mut record = crate::board::model_states::imported_record(asset, size);
                    record.library.clone_from(&library);
                    if let Some(name) = fp
                        .imported_body_models
                        .iter()
                        .find(|body| body.asset.as_ref() == Some(&asset.id))
                        .and_then(|body| body.source_path.as_deref())
                        .and_then(|path| path.rsplit(['/', '\\']).next())
                    {
                        let name = name.trim().chars().take(64).collect::<String>();
                        if !name.is_empty() && !name.chars().any(char::is_control) {
                            record.name = name.trim_end().into();
                        }
                    }
                    (Arc::new(record), BTreeSet::new())
                });
                refs.extend(used_by.iter().cloned());
            }
        }
        if !records.is_empty() {
            inventory.packaged_library = Some(library.clone());
            for (record, refs) in records.into_values() {
                if refs.is_empty() {
                    inventory.insert(Definition::Model(record.clone()), "")?;
                }
                for reference in refs {
                    inventory.insert(Definition::Model(record.clone()), &reference)?;
                }
            }
        }
        for entry in inventory.entries.values_mut() {
            entry.used_by.remove("");
        }
        inventory.group_symbols();
        inventory.group_footprints()?;
        inventory.imported_components(project, &library)?;
        // Preserve every pinned address for exact lookups and project edits. Only the
        // browser combines imported dependencies into one library with kind subfolders.
        if inventory.packaged_library.is_some() || !inventory.imported_parts.is_empty() {
            inventory.imported_collections.insert(library, "KiCad import");
        }
        inventory.imported_collections.values_mut().for_each(|name| *name = "KiCad import");
        inventory.load_local(&project.local_library)?;
        Ok(inventory)
    }

    /// Iterate exact revisions in stable address order, without collapsing older project pins.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values().filter(|e| !self.aliases.contains_key(&e.item.key))
    }

    /// Resolve only this project's saved record, even if a registered source conflicts or is offline.
    pub fn item(&self, key: &Key) -> Option<&Item> {
        self.entries.get(key).map(|entry| &entry.item)
    }

    /// Saved collection names are presentation metadata; missing sources never imply Project-only.
    pub fn library_name<'a>(&'a self, library: &'a str) -> &'a str {
        self.names.get(library).map(String::as_str).unwrap_or(library)
    }

    /// Group imported dependencies for project browsing, preserving their exact native addresses.
    pub fn project_collection<'a>(&self, library: &'a str) -> &'a str {
        match self.imported_collections.get(library) {
            Some(name) => name,
            None if library.starts_with("project-") => "project-only",
            None => library,
        }
    }

    /// Use the exact dependency graph captured with the placed generic part.
    pub fn resolve_part(&self, reference: &Reference) -> Result<&ResolvedPart, String> {
        self.parts.get(reference).map(Arc::as_ref).ok_or_else(|| "Generic part is not pinned in this project".into())
    }

    /// Resolve package geometry from the project's closure rather than from current source content.
    pub fn footprint(&self, reference: &Reference) -> Option<Arc<FootprintDefinition>> {
        self.item(&Key { library: reference.library.clone(), kind: Kind::Footprint, id: reference.id.clone(), revision: reference.revision })?
            .footprint()
    }

    /// Project overlays are built in key order from the inventory. Look up their
    /// own highest revision even if another registration shadows that address.
    pub(super) fn latest_key<'a>(&self, pinned: &Key, catalog: &'a Catalog) -> Option<&'a Key> {
        let first = Key { revision: 0, ..pinned.clone() };
        let last = Key { revision: u32::MAX, ..pinned.clone() };
        if self.imported_collections.contains_key(&pinned.library) {
            let source = catalog.sources.get(&format!("project:{}", pinned.library))?;
            let end = source.items.partition_point(|item| item.key <= last);
            return source.items[..end].last().filter(|item| item.key >= first).map(|item| &item.key);
        }
        catalog.registered_index.as_ref().unwrap_or(&catalog.index).range(first..=last).next_back().map(|(key, _)| key)
    }

    /// Distinguish deliberate project variants, source absence and same-address content conflicts.
    /// Newer source revisions are information only; this method never adopts an update.
    /// Exact and latest-revision lookups use the catalog index without scanning unrelated records.
    pub fn status(&self, item: &Item, catalog: &Catalog) -> &'static str {
        if item.key.library.starts_with("project-") {
            return "Project-only";
        }
        if self.imported_collections.contains_key(&item.key.library) {
            // Imported identifiers are project scoped. An external source with a matching
            // name cannot propose an update to one of these definitions.
            if let Some(latest) = self.latest_key(&item.key, catalog)
                && latest.revision > item.key.revision
            {
                return if catalog.conflicting(latest) || catalog.conflicting(&item.key) { "Conflict" } else { "Update available" };
            }
            return "Project-only";
        }
        if catalog.conflicting(&item.key) {
            return "Conflict";
        }
        let highest = self.latest_key(&item.key, catalog).map_or(0, |key| key.revision);
        let registered = catalog.registered_index.as_ref().unwrap_or(&catalog.index);
        let exact = registered.get(&item.key).and_then(|(source, index)| catalog.sources.get(source)?.items.get(*index));
        if let Some(candidate) = exact {
            let matches = match (&item.definition, &candidate.definition) {
                (Definition::Symbol(pinned), Definition::Symbol(source)) => matches_pinned(pinned, source),
                (Definition::Part(pinned), Definition::Part(source)) => {
                    pinned == source || catalog.resolve_part(&source.reference()).is_ok_and(|resolved| &resolved.definition == pinned)
                }
                _ => item.canonical == candidate.canonical,
            };
            if !matches {
                return "Conflict";
            }
        }
        if highest > item.key.revision {
            "Update available"
        } else if exact.is_some() {
            "Matches source"
        } else {
            "Source unavailable"
        }
    }

    /// Canonicalize each unique address once; reject ambiguous pins instead of picking a winner.
    fn insert(&mut self, definition: Definition, used_by: &str) -> Result<(), String> {
        let key = match &definition {
            Definition::Symbol(value) => Key { library: value.library.clone(), kind: Kind::Symbol, id: value.id.clone(), revision: value.revision() },
            Definition::Footprint(value) => {
                Key { library: value.library.clone(), kind: Kind::Footprint, id: value.id.clone(), revision: value.revision }
            }
            Definition::Part(value) => Key { library: value.library.clone(), kind: Kind::Part, id: value.id.clone(), revision: value.revision },
            Definition::Category(value) => {
                Key { library: value.library.clone(), kind: Kind::Category, id: value.id.clone(), revision: value.revision }
            }
            Definition::ManufacturerPart(value) => {
                Key { library: value.library.clone(), kind: Kind::ManufacturerPart, id: value.id.clone(), revision: value.revision }
            }
            Definition::Model(value) => Key { library: value.library.clone(), kind: Kind::Model, id: value.id.clone(), revision: value.revision },
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.item.definition != definition {
                return Err("Conflicting definitions in project inventory".into());
            }
            entry.used_by.insert(used_by.into());
            return Ok(());
        }
        let (name, license, canonical) = match &definition {
            Definition::Symbol(value) => {
                if let Some(provenance) = &value.provenance {
                    self.names.entry(value.library.clone()).or_insert_with(|| provenance.library_name.clone());
                    if value.library.starts_with("kicad-") && provenance.library_name == "Imported from KiCad" {
                        self.imported_collections.insert(value.library.clone(), "Schematic symbols");
                    }
                }
                (
                    &value.name,
                    value.provenance.as_ref().map(|p| p.license.clone()).unwrap_or_default(),
                    serde_json::to_value(super::saved_copy(value)),
                )
            }
            Definition::Footprint(value) => {
                if value.library.starts_with("kicad-") && value.source.kind == "kicad-board" {
                    self.imported_collections.insert(value.library.clone(), "Board footprints");
                }
                (&value.name, value.license.clone(), serde_json::to_value(value.as_ref()))
            }
            Definition::Part(value) => (&value.name, value.license.clone(), serde_json::to_value(value.as_ref())),
            Definition::Category(value) => (&value.name, value.license.clone(), serde_json::to_value(value.as_ref())),
            Definition::ManufacturerPart(value) => (&value.name, value.license.clone(), serde_json::to_value(value.as_ref())),
            Definition::Model(value) => (&value.name, value.license.clone(), serde_json::to_value(value.as_ref())),
        };
        let canonical = canonical.map_err(|error| error.to_string())?;
        let item = Item::new(key.clone(), name.clone(), license, String::new(), definition, canonical);
        self.entries.insert(key, Entry { item, used_by: BTreeSet::from([used_by.into()]) });
        Ok(())
    }
}
