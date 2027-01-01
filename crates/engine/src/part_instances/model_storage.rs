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

    /// Base part selections' pinned model records.
    pub(crate) fn base_model_records(&self) -> impl Iterator<Item = &Arc<ModelRecord>> {
        self.components.values().filter_map(|component| component.part.as_ref()).flat_map(|part| part.resolved.models.values())
    }

    /// Assembly-variant substitute selections' pinned model records.
    pub(crate) fn substitute_model_records(&self) -> impl Iterator<Item = &Arc<ModelRecord>> {
        self.assembly_variants.iter().flat_map(|variant| variant.substitutions.values()).flat_map(|part| part.resolved.models.values())
    }

    /// Base and substitute selections pin their models even when not fitted in the current build.
    pub(crate) fn model_records(&self) -> impl Iterator<Item = &Arc<ModelRecord>> {
        self.base_model_records().chain(self.substitute_model_records())
    }

    /// Every model record pinned by the project, by exact identity.
    pub(crate) fn pinned_models(&self) -> BTreeMap<Reference, Arc<ModelRecord>> {
        self.model_records().map(|record| (record.reference(), record.clone())).collect()
    }

    /// Whether an edit from `previous` needs a model pin scan: the project must have at least one
    /// Embed setting, and either its components or assembly-variant allocations must differ by
    /// identity. Both [`embed_new_pins`] and [`notices`] depend on this guard.
    fn needs_pin_update(&self, previous: &Self) -> bool {
        self.model_storage.has_embed()
            && (!Arc::ptr_eq(&previous.components, &self.components) || !Arc::ptr_eq(&previous.assembly_variants, &self.assembly_variants))
    }

    /// Whether the project carries embedded STEP bytes retained solely by an assembly-variant
    /// substitution (not also embedded by Base or packaged by a footprint).
    pub(crate) fn has_substitute_embedded_assets(&self) -> bool {
        if self.model_storage.is_default() || self.assembly_variants.is_empty() || self.asset_payloads.is_empty() {
            return false;
        }
        let substitute = embedded_assets(&self.model_storage, self.substitute_model_records());
        if substitute.is_empty() {
            return false;
        }
        let base = embedded_assets(&self.model_storage, self.base_model_records());
        let mut packaged = None;
        substitute.difference(&base).any(|(path, size)| {
            self.asset_payloads.get(path).is_some_and(|bytes| bytes.len() == *size)
                && !packaged.get_or_insert_with(|| assets::packaged_steps(self)).contains(path)
        })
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
        let packaged = assets::packaged_steps(project);
        payloads.retain(|path, _| !assets::is_model_asset_path(path) || packaged.contains(path));
        let mut refused = Vec::new();
        for (reference, record) in pinned.iter().filter(|(reference, _)| storage.mode(reference) == ModelMode::Embed) {
            if let Err(reason) = embed(&self.libraries, &project.asset_payloads, &mut payloads, record) {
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

    /// Embed the models this edit newly pins, as [`embed_new_pins`] does, with the installed
    /// libraries, and keep why any could not be embedded for the edit's warnings.
    pub(crate) fn embed_new_model_pins(&self, project: &mut Project) {
        let refused = embed_new_pins(self.project.as_deref(), project, &self.libraries);
        *self.model_refusals.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = refused;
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

/// Put the record's exact bytes in `payloads` unless they are there already, taking them from
/// `known` or else from `catalog`. The error says why the record cannot be embedded.
fn embed(catalog: &Catalog, known: &assets::Payloads, payloads: &mut assets::Payloads, record: &ModelRecord) -> Result<(), String> {
    if !needs_bytes(payloads, record)? {
        return Ok(());
    }
    let bytes = model_bytes(catalog, &[known], record)?;
    assets::insert_model(payloads, &record.geometry.sha256, bytes)
}

/// Apply redistribution policy before reading any library, including for a shared hash.
fn needs_bytes(payloads: &assets::Payloads, record: &ModelRecord) -> Result<bool, String> {
    match record.redistribution {
        Redistribution::NotAllowed => Err("redistribution: not_allowed".into()),
        Redistribution::Unknown => Err("redistribution: unknown".into()),
        Redistribution::Allowed => Ok(held(payloads, record).is_none()),
    }
}

/// The private worker already tried the source project's bytes. Retry only the new
/// unresolved pin against the editor's actual catalog, yielding during verification.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) async fn embed_from_catalog(
    catalog: &Catalog,
    payloads: &mut assets::Payloads,
    record: &ModelRecord,
    meter: &crate::library::sources::WorkMeter,
) -> Result<(), String> {
    if !needs_bytes(payloads, record)? {
        return Ok(());
    }
    let bytes = catalog.verified_model_asset_cooperative(record, meter).await.map_err(|error| format!("bytes are unavailable: {error}"))?;
    assets::insert_model(payloads, &record.geometry.sha256, bytes)
}

/// Embed the models an edit of `previous` newly pins in Embed, each with its exact bytes from
/// `catalog` in the same edit. A model that cannot be embedded (its record forbids it, no library
/// holds its bytes, or a size limit is reached) keeps its Embed setting without bytes, and the
/// edit is not refused for it: the reason is returned for the edit's warnings. Models pinned
/// before are left alone. Bytes that no allowed Embed record uses are dropped first, so they never
/// count against the total. Opening another project, edits that leave components and variants
/// untouched and all-Link projects skip the pin scan.
pub(crate) fn embed_new_pins(previous: Option<&Project>, project: &mut Project, catalog: &Catalog) -> Vec<(Reference, String)> {
    let Some(previous) = previous.filter(|previous| previous.same_document(project)) else { return Vec::new() };
    if !project.needs_pin_update(previous) {
        return Vec::new();
    }
    let before = previous.pinned_models();
    let pinned = project.pinned_models();
    let storage = project.model_storage.clone();
    let known = project.asset_payloads.clone();
    let packaged = assets::packaged_steps(project);
    let used = embedded_assets(&storage, pinned.values());
    let mut payloads = (*known).clone();
    payloads.retain(|path, bytes| !assets::is_model_asset_path(path) || packaged.contains(path) || used.contains(&(path.clone(), bytes.len())));
    let mut refused = Vec::new();
    for (reference, record) in pinned.iter().filter(|(reference, _)| !before.contains_key(*reference) && storage.mode(reference) == ModelMode::Embed)
    {
        if let Err(reason) = embed(catalog, &known, &mut payloads, record) {
            refused.push((reference.clone(), reason));
        }
    }
    if !payloads.keys().eq(project.asset_payloads.keys()) {
        project.asset_payloads = Arc::new(payloads);
    }
    refused
}

/// The warnings of an edit from `previous` to `project`: one for each model the edit newly pins
/// in Embed whose bytes the project does not carry for it, with the reason `refused` gives, else
/// the record's own.
pub(crate) fn notices(previous: Option<&Project>, project: Option<&Project>, refused: &[(Reference, String)]) -> Vec<Value> {
    let (Some(previous), Some(project)) = (previous, project) else { return Vec::new() };
    if !previous.same_document(project) || !project.needs_pin_update(previous) {
        return Vec::new();
    }
    let before = previous.pinned_models();
    project
        .pinned_models()
        .into_iter()
        .filter(|(reference, record)| {
            !before.contains_key(reference)
                && project.model_storage.mode(reference) == ModelMode::Embed
                && (record.redistribution != Redistribution::Allowed || held(&project.asset_payloads, record).is_none())
        })
        .map(|(reference, record)| {
            let reason = refused.iter().find(|(model, _)| *model == reference).map_or_else(
                || match record.redistribution {
                    Redistribution::NotAllowed => "redistribution: not_allowed".to_owned(),
                    Redistribution::Unknown => "redistribution: unknown".to_owned(),
                    Redistribution::Allowed => "bytes are unavailable".to_owned(),
                },
                |(_, reason)| reason.clone(),
            );
            let message = format!(
                "{} stays in Embed without its bytes ({reason}). Choose link for it, or make its bytes available and set embed again.",
                label(&reference)
            );
            serde_json::json!({"code": "model_not_embedded", "model": reference, "reason": reason, "message": message})
        })
        .collect()
}

/// The record's exact bytes when `payloads` holds them at its asset path with its size.
fn held<'a>(payloads: &'a assets::Payloads, record: &ModelRecord) -> Option<&'a Arc<[u8]>> {
    let bytes = payloads.get(&assets::model_asset_path(&record.geometry.sha256))?;
    (bytes.len() as u64 == record.geometry.size_bytes).then_some(bytes)
}
