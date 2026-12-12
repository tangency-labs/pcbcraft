//! Where a project keeps the geometry of its pinned 3D model records. Link (the default) saves
//! only the record, and the bytes come from an installed library found by hash. Embed also saves
//! the exact bytes once per hash as `assets/<sha256>.step`. The project default and the choice
//! for each model, keyed by its exact identity, are saved in `project.json`.
use crate::{
    CommandError, Project, Session,
    library::{
        parts::{ModelRecord, Redistribution, Reference},
        sources::Catalog,
    },
    persistence::assets,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Set the project default and per-model storage of pinned 3D model records.
pub const SET_MODEL_STORAGE: &str = "project.set_model_storage";
/// The most per-model choices one project keeps.
pub const MAX_MODEL_CHOICES: usize = 4096;

/// How a project keeps one model's geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelMode {
    /// Only the record is saved; the bytes come from an installed library.
    #[default]
    Link,
    /// The exact bytes are saved with the project.
    Embed,
}

/// The project default and the models whose mode differs from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelStorage {
    pub default: ModelMode,
    /// Only choices that differ from `default`; a redundant choice is never kept.
    pub models: BTreeMap<Reference, ModelMode>,
}

/// The canonical `model_storage` object of `project.json`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stored {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<ModelMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    models: Vec<StoredChoice>,
}

/// One per-model choice, keyed by the record's exact identity.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredChoice {
    library: String,
    id: String,
    revision: u32,
    mode: ModelMode,
}

impl ModelStorage {
    /// Whether this is all-Link, which is never stored.
    pub fn is_default(&self) -> bool {
        self.default == ModelMode::Link && self.models.is_empty()
    }

    /// Whether any model can be in Embed: the default or one choice.
    fn has_embed(&self) -> bool {
        self.default == ModelMode::Embed || self.models.values().any(|mode| *mode == ModelMode::Embed)
    }

    /// The mode a model record uses: its own choice, else the project default.
    pub fn mode(&self, reference: &Reference) -> ModelMode {
        self.models.get(reference).copied().unwrap_or(self.default)
    }

    /// Read the stored form, refusing any form the writer would not produce: an empty object,
    /// an explicit Link default, a choice equal to the default, unsorted or repeated identities.
    pub(crate) fn read(stored: Stored) -> Result<Self, String> {
        if stored.default == Some(ModelMode::Link) || (stored.default.is_none() && stored.models.is_empty()) {
            return Err("give an Embed default or at least one model choice; Link is the default and is omitted".into());
        }
        if stored.models.len() > MAX_MODEL_CHOICES {
            return Err(format!("at most {MAX_MODEL_CHOICES} model choices"));
        }
        let mut storage = Self { default: stored.default.unwrap_or_default(), models: BTreeMap::new() };
        for choice in stored.models {
            let reference = Reference { library: choice.library, id: choice.id, revision: choice.revision };
            reference.validate()?;
            if choice.mode == storage.default {
                return Err(format!("{} repeats the default mode", label(&reference)));
            }
            if storage.models.last_key_value().is_some_and(|(last, _)| *last >= reference) {
                return Err("model choices must be sorted by library, id and revision, each listed once".into());
            }
            storage.models.insert(reference, choice.mode);
        }
        Ok(storage)
    }

    /// The canonical one-line JSON object, for an entry point that stores a non-default setting.
    pub(crate) fn encode(&self) -> Result<String, String> {
        serde_json::to_string(&self.stored()).map_err(|error| error.to_string())
    }

    /// The stored form as a JSON value, as project inspection reports it.
    pub(crate) fn inspect(&self) -> Value {
        serde_json::to_value(self.stored()).unwrap_or(Value::Null)
    }

    /// The canonical stored form: Link default omitted, only differing choices listed.
    fn stored(&self) -> Stored {
        let models = self
            .models
            .iter()
            .map(|(reference, mode)| StoredChoice {
                library: reference.library.clone(),
                id: reference.id.clone(),
                revision: reference.revision,
                mode: *mode,
            })
            .collect();
        let default = (self.default != ModelMode::Link).then_some(self.default);
        Stored { default, models }
    }
}

/// `library/id rN`, the way refusals name a model record.
fn label(reference: &Reference) -> String {
    format!("{}/{} r{}", reference.library, reference.id, reference.revision)
}

/// The `(path, size)` of each asset an embedded record verifies against: its mode is Embed and
/// it may be redistributed. Bytes that match none of these are never saved.
pub(crate) fn embedded_assets<'a>(storage: &ModelStorage, records: impl Iterator<Item = &'a Arc<ModelRecord>>) -> BTreeSet<(String, usize)> {
    records
        .filter(|record| record.redistribution == Redistribution::Allowed && storage.mode(&record.reference()) == ModelMode::Embed)
        .filter_map(|record| Some((assets::model_asset_path(&record.geometry.sha256), usize::try_from(record.geometry.size_bytes).ok()?)))
        .collect()
}

/// Whether `bytes` at `path` match an embedded record's size and the SHA-256 in their name.
pub(crate) fn verified(embedded: &BTreeSet<(String, usize)>, path: &str, bytes: &[u8]) -> bool {
    embedded.contains(&(path.to_owned(), bytes.len())) && assets::model_asset_path(&format!("{:x}", Sha256::digest(bytes))) == path
}

impl Project {
    /// The project default and per-model storage of pinned 3D model records.
    pub fn model_storage(&self) -> &ModelStorage {
        &self.model_storage
    }

    /// Every model record pinned by a placed part, by exact identity.
    pub(crate) fn pinned_models(&self) -> BTreeMap<Reference, Arc<ModelRecord>> {
        let parts = self.components.values().filter_map(|component| component.part.as_ref());
        parts.flat_map(|part| part.resolved.models.iter().map(|(reference, record)| (reference.clone(), record.clone()))).collect()
    }
}

/// Parse a `link` or `embed` value.
fn mode(value: &Value) -> Result<ModelMode, CommandError> {
    serde_json::from_value(value.clone()).map_err(|_| CommandError::InvalidParams("A model storage mode is link or embed.".into()))
}

impl Session {
    /// Change the default and per-model modes as one undo step. Every model left in Embed must be
    /// embeddable: its record allows redistribution, and its exact bytes are in the project or an
    /// installed library, within the project total. Otherwise the edit is refused and names each
    /// such model, so keeping one linked is an explicit `link` choice. Link removes the bytes;
    /// records, bindings and alignment never change. A no-op publishes nothing.
    pub(crate) fn set_model_storage(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let pinned = project.pinned_models();
        let mut storage = (*project.model_storage).clone();
        if let Some(value) = params.get("default").filter(|value| !value.is_null()) {
            storage.default = mode(value)?;
        }
        for choice in params.get("models").and_then(Value::as_array).into_iter().flatten() {
            let reference: Reference = serde_json::from_value(choice["model"].clone())
                .map_err(|_| CommandError::InvalidParams("Each model choice names an exact model record: library, id and revision.".into()))?;
            // Removing a choice needs no placed part, so one that outlived its last part can go.
            if choice["mode"].is_null() {
                storage.models.remove(&reference);
                continue;
            }
            if !pinned.contains_key(&reference) {
                return Err(CommandError::InvalidParams(format!("{}: no placed part pins this model record.", label(&reference))));
            }
            storage.models.insert(reference, mode(&choice["mode"])?);
        }
        let default = storage.default;
        storage.models.retain(|_, mode| *mode != default);
        if storage.models.len() > MAX_MODEL_CHOICES {
            return Err(CommandError::CapExceeded(format!("A project keeps at most {MAX_MODEL_CHOICES} model choices.")));
        }
        let mut payloads = (*project.asset_payloads).clone();
        payloads.retain(|path, _| !assets::is_model_asset_path(path));
        let mut refused = Vec::new();
        for (reference, record) in pinned.iter().filter(|(reference, _)| storage.mode(reference) == ModelMode::Embed) {
            let result = match record.redistribution {
                Redistribution::Allowed => model_bytes(&self.libraries, &[&payloads, &project.asset_payloads], record)
                    .and_then(|bytes| assets::insert_model(&mut payloads, &record.geometry.sha256, bytes)),
                Redistribution::NotAllowed => Err("redistribution: not_allowed".into()),
                Redistribution::Unknown => Err("redistribution: unknown".into()),
            };
            if let Err(reason) = result {
                refused.push(format!("{} ({reason})", label(reference)));
            }
        }
        if !refused.is_empty() {
            return Err(CommandError::InvalidParams(format!(
                "These models cannot be embedded: {}. To keep them linked, choose mode link for each in the same edit.",
                refused.join("; ")
            )));
        }
        if storage == *project.model_storage && payloads.keys().eq(project.asset_payloads.keys()) {
            return Ok(());
        }
        let mut candidate = project.clone();
        candidate.model_storage = Arc::new(storage);
        candidate.asset_payloads = Arc::new(payloads);
        self.change(candidate)
    }

    /// Apply the model storage to the models this edit newly pins, as [`embed_new_pins`] does,
    /// with the installed libraries.
    pub(crate) fn embed_new_model_pins(&self, project: &mut Project) -> Result<(), CommandError> {
        embed_new_pins(self.project.as_deref(), project, &self.libraries)
    }
}

/// The record's exact bytes: the first of `known` that holds them (the edit's own payloads,
/// then the project's), else the first library in `catalog` that supplies them.
fn model_bytes(catalog: &Catalog, known: &[&assets::Payloads], record: &ModelRecord) -> Result<Arc<[u8]>, String> {
    match known.iter().find_map(|payloads| held(payloads, record)) {
        Some(bytes) => Ok(bytes.clone()),
        None => catalog.model_asset(record).map_err(|error| format!("bytes are unavailable: {error}")),
    }
}

/// Keep the setting true when an edit of `previous` pins a new model. Each model the edit newly
/// pins whose mode is Embed gets its exact bytes from `catalog` in the same edit; one that cannot
/// be embedded (its record forbids it, no library holds its bytes, or the total is reached) gets
/// an explicit Link choice, so a saved Embed travels with its bytes unless the project already
/// keeps [`MAX_MODEL_CHOICES`] choices; then it stays Embed without bytes. Models pinned before
/// keep their choices. Bytes no pinned Embed model uses are dropped first, so they never count
/// against the total. Opening another project, edits that leave the parts unchanged and
/// all-Link projects cost nothing.
pub(crate) fn embed_new_pins(previous: Option<&Project>, project: &mut Project, catalog: &Catalog) -> Result<(), CommandError> {
    let Some(previous) = previous.filter(|previous| previous.same_document(project)) else { return Ok(()) };
    if Arc::ptr_eq(&previous.components, &project.components) || !project.model_storage.has_embed() {
        return Ok(());
    }
    let before = previous.pinned_models();
    let pinned = project.pinned_models();
    let mut storage = (*project.model_storage).clone();
    let used: BTreeSet<String> = pinned
        .iter()
        .filter(|(reference, _)| storage.mode(reference) == ModelMode::Embed)
        .map(|(_, record)| assets::model_asset_path(&record.geometry.sha256))
        .collect();
    let mut payloads = (*project.asset_payloads).clone();
    payloads.retain(|path, _| !assets::is_model_asset_path(path) || used.contains(path));
    for (reference, record) in pinned.into_iter().filter(|(reference, _)| !before.contains_key(reference)) {
        if storage.mode(&reference) != ModelMode::Embed {
            continue;
        }
        // The record's own permission decides; bytes shared with another record never do.
        let embedded = record.redistribution == Redistribution::Allowed
            && (held(&payloads, &record).is_some()
                || model_bytes(catalog, &[&payloads], &record)
                    .and_then(|bytes| assets::insert_model(&mut payloads, &record.geometry.sha256, bytes))
                    .is_ok());
        // At the choice limit the model stays Embed without bytes, as after an open: a model never
        // refuses an electrical edit.
        if !embedded && (storage.models.contains_key(&reference) || storage.models.len() < MAX_MODEL_CHOICES) {
            storage.models.insert(reference, ModelMode::Link);
        }
    }
    let default = storage.default;
    storage.models.retain(|_, mode| *mode != default);
    if storage != *project.model_storage {
        project.model_storage = Arc::new(storage);
    }
    if !payloads.keys().eq(project.asset_payloads.keys()) {
        project.asset_payloads = Arc::new(payloads);
    }
    Ok(())
}

/// The record's exact bytes when `payloads` holds them at its asset path with its size.
fn held<'a>(payloads: &'a assets::Payloads, record: &ModelRecord) -> Option<&'a Arc<[u8]>> {
    let bytes = payloads.get(&assets::model_asset_path(&record.geometry.sha256))?;
    (bytes.len() as u64 == record.geometry.size_bytes).then_some(bytes)
}
