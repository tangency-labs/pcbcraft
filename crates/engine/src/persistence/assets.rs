//! Content-addressed payloads carried with a native project.

use crate::board::definition;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) type Payloads = BTreeMap<String, Arc<[u8]>>;
/// Maximum bytes in one non-model binary asset.
pub const MAX_ASSET_BYTES: usize = 8 * 1024 * 1024;
/// The largest embedded 3D model asset: the size limit of the model record itself.
pub const MAX_MODEL_ASSET_BYTES: usize = crate::library::parts::MAX_MODEL_BYTES as usize;
/// All embedded 3D model assets of one project together. Other assets keep their own limit.
pub const MAX_MODEL_ASSETS_BYTES: usize = 256 * 1024 * 1024;

/// Whether `name` is 64 lowercase hexadecimal digits.
fn is_digest(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
}

/// A project asset: `assets/<sha256>`, or an embedded 3D model at `assets/<sha256>.step`.
pub fn is_asset_path(path: &str) -> bool {
    path.strip_prefix("assets/").is_some_and(is_digest) || is_model_asset_path(path)
}

/// An embedded 3D model asset, `assets/<sha256>.step`.
pub fn is_model_asset_path(path: &str) -> bool {
    path.strip_prefix("assets/").and_then(|name| name.strip_suffix(".step")).is_some_and(is_digest)
}

/// The project path of the embedded bytes whose SHA-256 is `sha256`.
pub(crate) fn model_asset_path(sha256: &str) -> String {
    format!("assets/{sha256}.step")
}

/// Check an asset's size, and an ordinary asset's content against its path. A model asset's
/// content is checked when a record adopts it, so a changed or empty one never blocks the open.
pub(crate) fn check_payload(path: &str, bytes: &[u8]) -> Result<(), String> {
    if is_model_asset_path(path) {
        return if bytes.len() > MAX_MODEL_ASSET_BYTES { Err(format!("{path}: model asset exceeds its size limit")) } else { Ok(()) };
    }
    if bytes.is_empty() || bytes.len() > MAX_ASSET_BYTES {
        return Err(format!("{path}: asset payload is empty or exceeds its size limit"));
    }
    let digest = format!("{:x}", Sha256::digest(bytes));
    if path.strip_prefix("assets/") != Some(digest.as_str()) {
        return Err(format!("{path}: asset content does not match its SHA-256 path"));
    }
    Ok(())
}

/// Keep one copy of each exact source payload and return its portable path and digest.
pub(crate) fn store(payloads: &mut Payloads, bytes: Vec<u8>) -> Result<(String, String), String> {
    if bytes.is_empty() || bytes.len() > MAX_ASSET_BYTES {
        return Err("asset payload is empty or exceeds its size limit".into());
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let path = format!("assets/{digest}");
    insert_validated(payloads, path.clone(), Arc::from(bytes))?;
    Ok((path, digest))
}

/// Adopt bytes already verified against this content-addressed asset path.
pub(crate) fn insert_validated(payloads: &mut Payloads, path: String, bytes: Arc<[u8]>) -> Result<(), String> {
    const MAX_PROJECT_ASSET_BYTES: usize = 24 * 1024 * 1024;
    if !payloads.contains_key(&path) {
        let size = payloads.iter().filter(|(path, _)| !is_model_asset_path(path)).map(|(_, payload)| payload.len()).sum::<usize>();
        if size.saturating_add(bytes.len()) > MAX_PROJECT_ASSET_BYTES {
            return Err("project asset bytes exceed the storage limit".into());
        }
    }
    payloads.entry(path).or_insert(bytes);
    Ok(())
}

/// Adopt verified model bytes at `assets/<sha256>.step`, once per hash, within the total
/// limit for embedded models.
pub(crate) fn insert_model(payloads: &mut Payloads, sha256: &str, bytes: Arc<[u8]>) -> Result<(), String> {
    let path = model_asset_path(sha256);
    if !payloads.contains_key(&path) {
        let size = model_bytes(payloads.iter().map(|(path, bytes)| (path.as_str(), bytes.len())));
        if size.saturating_add(bytes.len()) > MAX_MODEL_ASSETS_BYTES {
            return Err(format!("embedded models would exceed their {} MiB project total", MAX_MODEL_ASSETS_BYTES >> 20));
        }
    }
    payloads.entry(path).or_insert(bytes);
    Ok(())
}

/// The bytes of the embedded model assets among `(path, size)` entries.
pub(super) fn model_bytes<'a>(entries: impl Iterator<Item = (&'a str, usize)>) -> usize {
    entries.filter(|(path, _)| is_model_asset_path(path)).map(|(_, size)| size).sum()
}

/// Only STEP payloads referenced by a footprint body participate in model recovery.
pub(crate) fn footprint_steps(definition: &crate::board::definition::FootprintDefinition) -> impl Iterator<Item = &String> {
    footprint_models(definition).map(|asset| &asset.path)
}

pub(crate) fn footprint_models(
    definition: &crate::board::definition::FootprintDefinition,
) -> impl Iterator<Item = &crate::board::footprint_assets::Asset> {
    use crate::board::footprint_assets::{MediaType, Storage};
    definition.assets.iter().filter(|a| {
        a.storage == Storage::Packaged
            && a.media_type == MediaType::Step
            && a.path == model_asset_path(&a.sha256)
            && definition.imported_body_models.iter().any(|body| body.asset.as_ref() == Some(&a.id))
    })
}

/// Cleared schematic assignments and deleted board placements can leave cached definitions.
/// Count only those the writer will pin, building the key set only if a STEP body needs it.
fn collect_retained_steps(
    paths: &mut BTreeSet<String>,
    definitions: &BTreeMap<definition::Key, Arc<definition::FootprintDefinition>>,
    used_keys: impl Fn() -> BTreeSet<definition::Key>,
) {
    let mut used = None;
    for (key, definition) in definitions {
        for path in footprint_steps(definition) {
            if used.get_or_insert_with(&used_keys).contains(key) {
                paths.insert(path.clone());
            }
        }
    }
}

/// Keep imported bodies independent of changes to the library's Link/Embed preferences.
pub(crate) fn packaged_steps(project: &crate::Project) -> BTreeSet<String> {
    let parts = project
        .components
        .values()
        .filter_map(|component| component.part.as_ref())
        .chain(project.assembly_variants.iter().flat_map(|variant| variant.substitutions.values()));
    let mut paths = parts
        .flat_map(|selection| selection.resolved.footprints.values())
        .flat_map(|definition| footprint_steps(definition).cloned())
        .chain(project.local_library.footprints().flatten().flat_map(|fp| footprint_steps(&fp).cloned().collect::<Vec<_>>()))
        .collect();
    collect_retained_steps(&mut paths, &project.board.definitions, || project.board.used_package_keys());
    let schematic = &project.schematic_packages;
    collect_retained_steps(&mut paths, &schematic.definitions, || schematic.assignments.values().map(|assignment| assignment.key()).collect());
    paths
}

/// Require the declared content address and a project payload for every packaged asset.
/// Library-relative files need not be available offline; payload bytes are checked separately.
pub(crate) fn check_references(definition: &crate::board::definition::FootprintDefinition, payloads: &Payloads) -> Result<(), String> {
    for asset in &definition.assets {
        if asset.media_type == crate::board::footprint_assets::MediaType::Step && asset.path == model_asset_path(&asset.sha256) {
            // Like pinned STEP records, the footprint can outlive missing geometry.
            continue;
        }
        if asset.storage == crate::board::footprint_assets::Storage::Packaged
            && (asset.path.strip_prefix("assets/") != Some(asset.sha256.as_str()) || !payloads.contains_key(&asset.path))
        {
            return Err(format!("{}: missing or mismatched packaged footprint asset", asset.path));
        }
    }
    Ok(())
}
