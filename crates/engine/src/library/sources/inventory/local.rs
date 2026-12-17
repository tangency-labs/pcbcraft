//! Immutable project revisions, independent of writable source folders.
use super::*;
use crate::library::parts::{ManufacturerPart, PartDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    key: Key,
    body: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LocalLibrary {
    format: String,
    items: Vec<Revision>,
}

impl LocalLibrary {
    const FORMAT: &'static str = "pcbcraft-project-library/1";
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    /// Retain packaged geometry even when no placed component uses the edited revision.
    pub(crate) fn footprints(&self) -> impl Iterator<Item = Result<Arc<FootprintDefinition>, String>> + '_ {
        self.items.iter().filter(|r| r.key.kind == Kind::Footprint).map(|r| crate::board::definition::read_saved(r.body.to_string().as_bytes()))
    }

    /// Supply project revisions to the existing review workflow without registering a source.
    pub(crate) fn updates<'a>(&self, catalog: &'a Catalog) -> Result<std::borrow::Cow<'a, Catalog>, String> {
        if self.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(catalog));
        }
        let mut inventory = Inventory::default();
        inventory.insert_local(self)?;
        Ok(std::borrow::Cow::Owned(inventory.draft_catalog(catalog)))
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|e| e.to_string())
    }
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let records: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if records.format != Self::FORMAT || records.is_empty() || records.items.len() > 65536 {
            return Err("Invalid project library format or size.".into());
        }
        Ok(records)
    }
}

impl Inventory {
    /// Only project-owned import records can be edited in place.
    pub fn editable_import(&self, key: &Key) -> bool {
        self.entries.contains_key(key)
            && self.project_collection(&key.library) == "KiCad import"
            && matches!(key.kind, Kind::Part | Kind::ManufacturerPart | Kind::Footprint | Kind::Symbol)
    }

    fn insert_local(&mut self, local: &LocalLibrary) -> Result<(), String> {
        if local.is_empty() {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        for Revision { key, body } in &local.items {
            if !key.library.starts_with("kicad-") || !seen.insert(key) {
                return Err("Invalid or duplicate local library revision.".into());
            }
            if let Some(entry) = self.entries.get(key) {
                if &entry.item.canonical != body {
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

    pub(super) fn load_local(&mut self, local: &LocalLibrary) -> Result<(), String> {
        if local.is_empty() {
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
    pub fn save_import_item(&mut self, owner: uuid::Uuid, expected: u64, base: Option<&Key>, kind: Kind, mut body: Value) -> Result<Key, String> {
        let mut project = self.open_project().map_err(|e| e.to_string())?.clone();
        if project.id() != owner || self.revision() != expected {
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
                && let Some(provenance) = inventory.item(base).and_then(|i| i.canonical.get("provenance"))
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
        let local = Arc::make_mut(&mut project.local_library);
        // Snapshot the imported closure once. Later removal or revision adoption can
        // release the last placement pin without orphaning a locally authored part.
        if local.is_empty() {
            local.items.extend(
                inventory
                    .entries
                    .values()
                    .filter(|e| inventory.editable_import(&e.item.key))
                    .map(|e| Revision { key: e.item.key.clone(), body: e.item.canonical.clone() }),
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
