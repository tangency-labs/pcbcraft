//! Immutable project revisions, independent of writable source folders.
use super::*;
use crate::library::parts::{Category, ManufacturerPart, PartDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Revision {
    key: Key,
    body: Value,
}

impl<'de> Deserialize<'de> for Revision {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawRevision<'a> {
            key: Key,
            #[serde(borrow)]
            body: &'a serde_json::value::RawValue,
        }

        // Check symbol declarations before conversion to Value can hide duplicate keys.
        let RawRevision { key, body } = RawRevision::deserialize(deserializer)?;
        let body = if key.kind == Kind::Symbol {
            crate::library::parse_symbol_json(body.get().as_bytes()).map_err(serde::de::Error::custom)?
        } else {
            serde_json::from_str(body.get()).map_err(serde::de::Error::custom)?
        };
        Ok(Self { key, body })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LocalLibrary {
    format: String,
    items: Vec<Revision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    git_pins: Vec<GitPin>,
    // Symbols store only a binding. Keep schemas not already carried by their resolved part.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    symbol_categories: Vec<Category>,
    /// Byte counts keyed by digest for external footprint assets. Locators stay on the bodies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    linked_sizes: BTreeMap<String, u64>,
    /// Preserve the exact identity required by a local part if optional STEP bytes are lost.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    packaged_sizes: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GitPin {
    key: Key,
    repository: super::super::GitOrigin,
    path: String,
    definition_sha256: String,
    provenance_sha256: String,
}

impl GitPin {
    // Native filenames are not derived from IDs. Bind the actual record path to the pin
    // so even a different, syntactically valid filename cannot silently replace it.
    fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let value = json!([self.key, self.repository, self.path, self.definition_sha256]);
        format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
    }

    /// Require a valid Git origin, commit and snapshot digest, a 64-digit lowercase hex
    /// definition digest and a native JSON path in the record kind's directory. The saved
    /// fingerprint must bind that path, repository and digest to this exact key.
    fn valid(&self) -> bool {
        let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
        let directory = match self.key.kind {
            Kind::Symbol => "symbols",
            Kind::Footprint => "footprints",
            Kind::Category => "categories",
            Kind::Part => "parts",
            Kind::ManufacturerPart => "manufacturer-parts",
            Kind::Model => "models",
        };
        self.repository.valid()
            && self.definition_sha256.len() == 64
            && hex(&self.definition_sha256)
            && super::super::is_document_path(&self.path)
            && self.path.split_once('/').is_some_and(|(dir, _)| dir == directory)
            && self.provenance_sha256 == self.fingerprint()
    }
}

impl Catalog {
    /// Capture the new dependency closure inside the same undoable project publication.
    /// A refresh or an unrelated edit must not relabel an existing project definition.
    pub(crate) fn pin_git(&self, before: Option<&Project>, next: &mut Project, acquire: bool) -> Result<(), String> {
        if (!acquire || !self.sources.values().any(|s| s.git.is_some()))
            && next.local_library.git_pins.is_empty()
            && next.local_library.symbol_categories.is_empty()
        {
            return Ok(());
        }
        let mut inventory = Inventory::from_project(next)?;
        let prior = before.and_then(|p| Inventory::from_project(p).ok());
        let mut categories = BTreeMap::new();
        for component in next.components() {
            let Some(binding) = &component.definition.category else { continue };
            let reference = &binding.definition;
            if component.part.as_ref().and_then(|part| part.resolved.category.as_ref()).is_some_and(|category| category.reference() == *reference) {
                continue;
            }
            let key = category_key(reference);
            // Reuse the project copy even offline or after its source has moved on. Never
            // attach a newly registered source to an old placement on an unrelated edit.
            let existing = inventory.item(&key).or_else(|| prior.as_ref()?.item(&key)).and_then(Item::category);
            let unchanged =
                before.and_then(|p| p.components.get(&component.ordinal)).is_some_and(|old| old.definition.category == component.definition.category);
            let required = acquire && !unchanged && component.part.as_ref().is_some_and(|part| part.resolved.reviewed_digest.is_some());
            let supplied = if acquire && !unchanged {
                match self.category(reference) {
                    Ok(category) => Some(category),
                    Err(error) if required || error.starts_with("Conflicting ") => return Err(error),
                    Err(_) => None,
                }
            } else {
                None
            };
            if let (Some(pinned), Some(incoming)) = (&existing, &supplied)
                && pinned != incoming
            {
                return Err(format!("Conflicting project definition for {}.", key.describe()));
            }
            let Some(category) = existing.or(supplied) else {
                if required {
                    return Err(format!("Missing required symbol category {}.", key.describe()));
                }
                continue;
            };
            if required {
                binding.validate_category(&category)?;
                inventory.insert(Definition::Category(category.clone()), component.reference())?;
                categories.insert(key, category);
            } else if binding.validate_category(&category).is_ok()
                && inventory.insert(Definition::Category(category.clone()), component.reference()).is_ok()
            {
                categories.insert(key, category);
            }
        }
        let mut pins: BTreeMap<_, _> = next
            .local_library
            .git_pins
            .iter()
            .filter(|p| inventory.item_digest(&p.key).as_ref() == Some(&p.definition_sha256))
            .map(|p| (p.key.clone(), p.clone()))
            .collect();
        for entry in inventory.entries() {
            let key = &entry.item.key;
            if !acquire || pins.contains_key(key) || prior.as_ref().is_some_and(|p| p.item(key).is_some()) {
                continue;
            }
            let Some((id, index)) = self.index.get(key) else {
                continue;
            };
            let source = &self.sources[id];
            let Some(repository) = &source.git else {
                continue;
            };
            if !self.source_available(id) || inventory.status(&entry.item, self) == "Conflict" {
                continue;
            }
            let item = &source.items[*index];
            let mut pin = GitPin {
                key: key.clone(),
                repository: repository.clone(),
                path: item.file.clone(),
                definition_sha256: entry.item.digest().to_owned(),
                provenance_sha256: String::new(),
            };
            pin.provenance_sha256 = pin.fingerprint();
            pins.insert(key.clone(), pin);
        }
        let categories: Vec<_> = categories.into_values().map(|category| (*category).clone()).collect();
        let pins: Vec<_> = pins.into_values().collect();
        if next.local_library.git_pins != pins || next.local_library.symbol_categories != categories {
            let local = Arc::make_mut(&mut next.local_library);
            local.format = LocalLibrary::FORMAT.into();
            local.git_pins = pins;
            local.symbol_categories = categories;
            if local.git_pins.len() > 65536 || local.symbol_categories.len() > 65536 || local.encode()?.len() > crate::persistence::MAX_DOCUMENT_BYTES
            {
                return Err("Project library exceeds the native document limit.".into());
            }
        }
        Ok(())
    }
}

fn category_key(reference: &Reference) -> Key {
    Key { library: reference.library.clone(), kind: Kind::Category, id: reference.id.clone(), revision: reference.revision }
}

impl LocalLibrary {
    pub(super) fn categories(&self) -> BTreeMap<Reference, Arc<Category>> {
        self.symbol_categories.iter().map(|category| (category.reference(), Arc::new(category.clone()))).collect()
    }

    const FORMAT: &'static str = "pcbcraft-project-library/1";
    pub(super) fn owned_libraries(&self) -> impl Iterator<Item = &str> {
        self.items.iter().map(|revision| revision.key.library.as_str())
    }

    pub(super) fn packaged_size(&self, digest: &str) -> Option<u64> {
        self.packaged_sizes.get(digest).copied()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
            && self.git_pins.is_empty()
            && self.symbol_categories.is_empty()
            && self.linked_sizes.is_empty()
            && self.packaged_sizes.is_empty()
    }
    /// Retain packaged geometry even when no placed component uses the edited revision.
    pub(crate) fn footprints(&self) -> impl Iterator<Item = Result<Arc<FootprintDefinition>, String>> + '_ {
        self.items.iter().filter(|r| r.key.kind == Kind::Footprint).map(|r| crate::board::definition::read_saved(r.body.to_string().as_bytes()))
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|e| e.to_string())
    }
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let records: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let mut seen = BTreeSet::new();
        if records.format != Self::FORMAT
            || records.git_pins.len() > 65536
            || records.git_pins.iter().any(|pin| !seen.insert(&pin.key) || !pin.valid())
            || records.symbol_categories.len() > 65536
            || records.categories().len() != records.symbol_categories.len()
            || records.is_empty()
            || records.items.len() > 65536
            || records.linked_sizes.len() > 65536
            || records.packaged_sizes.len() > 65536
            || records.linked_sizes.iter().chain(&records.packaged_sizes).any(|(digest, size)| {
                digest.len() != 64
                    || !digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    || !(1..=crate::library::parts::MAX_MODEL_BYTES).contains(size)
            })
        {
            return Err("Invalid project library format or size.".into());
        }
        Ok(records)
    }
}

impl Inventory {
    /// Identify the exact definition a project editor started with across unrelated edits.
    pub fn item_digest(&self, key: &Key) -> Option<String> {
        self.item(key).map(|item| item.digest().to_owned())
    }

    /// Only project-owned import records can be edited in place.
    pub fn editable_import(&self, key: &Key) -> bool {
        self.entries.contains_key(key)
            && self.project_collection(&key.library) == "KiCad import"
            && matches!(key.kind, Kind::Part | Kind::ManufacturerPart | Kind::Footprint | Kind::Symbol)
    }

    fn insert_local(&mut self, local: &LocalLibrary) -> Result<(), String> {
        if local.items.is_empty() {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        for Revision { key, body } in &local.items {
            if !key.library.starts_with("kicad-") || !seen.insert(key) {
                return Err("Invalid or duplicate local library revision.".into());
            }
            if let Some(entry) = self.entries.get(key) {
                if entry.item.canonical() != body {
                    return Err("Local definition conflicts with a project pin.".into());
                }
                self.imported_collections.insert(key.library.clone(), "KiCad import");
                continue;
            }
            let definition = match key.kind {
                Kind::Symbol => Definition::Symbol(crate::library::read_saved_copy(body.clone())?),
                Kind::Footprint => Definition::Footprint(crate::board::definition::read_saved(body.to_string().as_bytes())?),
                Kind::Part => Definition::Part(Arc::new(PartDefinition::read(&body.to_string())?)),
                Kind::ManufacturerPart => Definition::ManufacturerPart(Arc::new(ManufacturerPart::read(&body.to_string())?)),
                _ => return Err("Unsupported local library item.".into()),
            };
            self.insert(definition, "")?;
            let entry = self.entries.get_mut(key).ok_or("Project library identity mismatch.")?;
            if !entry.used_by.remove("") {
                return Err("Invalid project library address.".into());
            }
            self.imported_collections.insert(key.library.clone(), "KiCad import");
        }
        Ok(())
    }

    pub(super) fn validate_git_pins(&self, local: &LocalLibrary) -> Result<(), String> {
        if local.git_pins.iter().any(|pin| self.item_digest(&pin.key).as_ref() != Some(&pin.definition_sha256))
            || local
                .symbol_categories
                .iter()
                .any(|category| self.item(&category_key(&category.reference())).and_then(Item::category).as_deref() != Some(category))
        {
            return Err("Git provenance does not match the project definition.".into());
        }
        Ok(())
    }

    pub(super) fn load_local(&mut self, local: &LocalLibrary) -> Result<(), String> {
        if local.items.is_empty() {
            return Ok(());
        }
        self.insert_local(local)?;
        let catalog = self.draft_catalog(&Catalog::default());
        for Revision { key, .. } in &local.items {
            let item = catalog.item(key)?;
            if let Some(p) = item.part() {
                let reference = Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision };
                crate::part_authoring::Record::Part((*p).clone()).validate(&catalog)?;
                self.parts.insert(reference.clone(), Arc::new(catalog.resolve_part(&reference)?.clone()));
            }
            if let Some(p) = item.manufacturer_part() {
                crate::part_authoring::Record::Orderable((*p).clone()).validate(&catalog)?;
            }
        }
        Ok(())
    }
}

impl crate::Session {
    /// Commit a native draft to its owning project. Placed components keep their pins.
    ///
    /// # Errors
    /// A stale draft, invalid dependency or failed storage round trip leaves history unchanged.
    pub fn save_import_item(&mut self, owner: uuid::Uuid, expected: u64, base: Option<&Key>, kind: Kind, body: Value) -> Result<Key, String> {
        let params = serde_json::json!({"expected_revision":expected, "draft":{"owner":owner,"base":base,"kind":kind,"body":body}});
        let result = self.execute(super::super::SAVE_PROJECT_ITEM, &params).map_err(|e| e.to_string())?;
        serde_json::from_value(result["key"].clone()).map_err(|e| e.to_string())
    }

    pub(in crate::library::sources) fn commit_import_item(
        &mut self,
        owner: uuid::Uuid,
        base: Option<&Key>,
        kind: Kind,
        mut body: Value,
    ) -> Result<Key, String> {
        let mut project = self.open_project().map_err(|e| e.to_string())?.clone();
        if project.id() != owner {
            return Err("The project changed. Reopen the library item before saving.".into());
        }
        let inventory = Inventory::for_browser(&project)?;
        let id = body["id"].as_str().ok_or("Missing library item ID.")?.to_owned();
        let key = if let Some(base) = base {
            if !inventory.editable_import(base) || base.kind != kind || base.id != id || body["library"] != base.library {
                return Err("The original project item is unavailable.".into());
            }
            // The standalone drawing editor leaves library attribution to its publisher.
            if kind == Kind::Symbol
                && let Some(provenance) = inventory.item(base).and_then(|i| i.canonical().get("provenance"))
            {
                body["provenance"] = provenance.clone();
            }
            let mut next = base.clone();
            next.revision = base.revision.checked_add(1).ok_or("Revision limit reached.")?;
            next
        } else {
            if inventory.imported_collections.is_empty() {
                return Err("No imported project library.".into());
            }
            Key { library: "kicad-import".into(), kind, id, revision: 1 }
        };
        if inventory.entries.keys().any(|k| k.kind == kind && k.library == key.library && k.id == key.id && k.revision >= key.revision) {
            return Err("A newer project item exists. Open its latest revision.".into());
        }
        body["revision"] = json!(key.revision);
        body["library"] = json!(key.library);
        let packaged_sizes: Vec<_> = inventory
            .entries()
            .filter_map(|entry| {
                let model = entry.item.model()?;
                project.embedded_model_bytes(&model)?;
                Some((model.geometry.sha256.clone(), model.geometry.size_bytes))
            })
            .collect();
        let local = Arc::make_mut(&mut project.local_library);
        local.packaged_sizes.extend(packaged_sizes);
        // Snapshot the imported closure once. Later removal or revision adoption can
        // release the last placement pin without orphaning a locally authored part.
        if local.items.is_empty() {
            local.items.extend(
                inventory
                    .entries
                    .values()
                    .filter(|e| inventory.editable_import(&e.item.key))
                    .map(|e| Revision { key: e.item.key.clone(), body: e.item.canonical().clone() }),
            );
            local.format = LocalLibrary::FORMAT.into();
        }
        local.items.push(Revision { key: key.clone(), body });
        let prepared = self.prepare_change(project).map_err(|e| e.to_string())?;
        let documents = crate::persistence::encode_documents(prepared.snapshot.clone())?;
        crate::persistence::decode_documents(&documents)?;
        self.publish(prepared);
        Ok(key)
    }
}

impl Project {
    /// Collect placement pins once. Keep derived browser rows out of the pin comparisons and
    /// isolate the two synchronous import operations from each other and from ordinary review.
    pub(in crate::library::sources) async fn review_inputs<'a>(
        &self,
        catalog: &'a Catalog,
        meter: &WorkMeter,
    ) -> Result<(Inventory, std::borrow::Cow<'a, Catalog>), String> {
        let inventory = Inventory::collect_cooperative(self, meter).await?;
        if self.local_library.items.is_empty() {
            return Ok((inventory, std::borrow::Cow::Borrowed(catalog)));
        }
        let mut pins = Inventory::default();
        for (key, entry) in &inventory.entries {
            meter.charge(1).await;
            pins.entries.insert(key.clone(), Entry { item: entry.item.clone(), used_by: BTreeSet::new() });
        }
        for (library, name) in &inventory.imported_collections {
            meter.charge(1).await;
            pins.imported_collections.insert(library.clone(), *name);
        }
        // Browser grouping and catalog conflict rebuilding are indivisible. Consume the
        // whole step for each, so cancellation is observed between them even on small imports.
        meter.charge(usize::MAX).await;
        let browser = inventory.with_browser_records(self)?;
        meter.charge(usize::MAX).await;
        let overlay = browser.draft_catalog(catalog);
        Ok((pins, std::borrow::Cow::Owned(overlay)))
    }

    /// Supply project revisions to the existing review workflow without registering a source.
    pub(crate) fn library_updates<'a>(&self, catalog: &'a Catalog) -> Result<std::borrow::Cow<'a, Catalog>, String> {
        if self.local_library.items.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(catalog));
        }
        let inventory = Inventory::for_browser(self)?;
        Ok(std::borrow::Cow::Owned(inventory.draft_catalog(catalog)))
    }

    /// Pin sizes for references actually retained by the importer. A skipped footprint
    /// must not leave a model behind. Keep geometry in a separate, disposable cache.
    pub fn pin_imported_models(&mut self, mut sizes: BTreeMap<String, u64>) {
        if sizes.is_empty() {
            return;
        }
        let mut kept = BTreeMap::new();
        for asset in self.board.definitions.values().flat_map(|fp| &fp.assets) {
            if asset.storage == crate::board::footprint_assets::Storage::LibraryRelative
                && let Some(size) = sizes.remove(&asset.sha256)
            {
                kept.insert(asset.sha256.clone(), size);
            }
        }
        if !kept.is_empty() {
            let local = Arc::make_mut(&mut self.local_library);
            local.format = LocalLibrary::FORMAT.into();
            local.linked_sizes = kept;
        }
    }

    /// Return explicit STEP bindings only. Provenance on an unresolved body grants no access.
    pub fn linked_step_sources(&self) -> BTreeSet<(String, String, u64)> {
        use crate::board::footprint_assets::{MediaType, Storage};
        let mut sources = BTreeSet::new();
        if self.local_library.linked_sizes.is_empty() {
            return sources;
        }
        let mut collect = |fp: &FootprintDefinition| {
            for body in &fp.imported_body_models {
                if let (Some(id), Some(source)) = (&body.asset, &body.source_path)
                    && let Some(asset) =
                        fp.assets.iter().find(|a| a.id == *id && a.media_type == MediaType::Step && a.storage == Storage::LibraryRelative)
                    && let Some(size) = self.linked_model_size(&asset.sha256)
                {
                    sources.insert((source.clone(), asset.sha256.clone(), size));
                }
            }
        };
        for fp in self.board.definitions.values() {
            collect(fp);
        }
        for fp in self.local_library.footprints().flatten() {
            collect(&fp);
        }
        sources
    }

    /// The expected size remains available when a model directory is offline.
    pub fn linked_model_size(&self, digest: &str) -> Option<u64> {
        self.local_library.linked_sizes.get(digest).copied()
    }

    /// Adopt only bytes matching a pinned external identity, never as a package payload.
    pub fn cache_linked_step(&mut self, digest: &str, bytes: Arc<[u8]>) -> bool {
        use sha2::{Digest, Sha256};
        if self.linked_model_size(digest) == Some(bytes.len() as u64)
            && bytes.trim_ascii_start().starts_with(b"ISO-10303-21;")
            && format!("{:x}", Sha256::digest(&bytes)) == digest
        {
            Arc::make_mut(&mut self.linked_steps).insert(digest.into(), bytes);
            return true;
        }
        false
    }
}
