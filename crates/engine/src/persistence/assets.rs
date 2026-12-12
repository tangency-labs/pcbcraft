//! Content-addressed payloads carried with a native project.

use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) type Payloads = BTreeMap<String, Arc<[u8]>>;
pub(crate) const MAX_ASSET_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn is_asset_path(path: &str) -> bool {
    path.strip_prefix("assets/")
        .is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)))
}

pub(crate) fn check_payload(path: &str, bytes: &[u8]) -> Result<(), String> {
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
        let size = payloads.values().map(|payload| payload.len()).sum::<usize>();
        if size.saturating_add(bytes.len()) > MAX_PROJECT_ASSET_BYTES {
            return Err("project asset bytes exceed the storage limit".into());
        }
    }
    payloads.entry(path).or_insert(bytes);
    Ok(())
}

pub(super) fn check_references(definition: &crate::board::definition::FootprintDefinition, payloads: &Payloads) -> Result<(), String> {
    for asset in &definition.assets {
        if asset.storage == crate::board::footprint_assets::Storage::Packaged
            && (asset.path.strip_prefix("assets/") != Some(asset.sha256.as_str()) || !payloads.contains_key(&asset.path))
        {
            return Err(format!("{}: missing or mismatched packaged footprint asset", asset.path));
        }
    }
    Ok(())
}
