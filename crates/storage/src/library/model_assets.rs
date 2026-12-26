//! Read exact saved model bytes without following links or consulting import provenance.
use crate::bound::Directory;
use pcbcraft_engine::library::parts::ModelRecord;
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};

#[cfg(test)]
mod tests;

/// Read one model's saved asset from its library, bounded by its declared size (at most 64 MiB).
/// The selected root, asset directories and leaf are opened without following links. Missing, oversized,
/// changed-size or changed-hash assets are refused; this never writes or fetches another file.
pub fn read(root: &Path, record: &ModelRecord) -> Result<Vec<u8>, String> {
    record.validate()?;
    let mut folder = Directory::open(root).map_err(|error| format!("Library folder is unavailable: {error}"))?;
    for name in ["models", "assets"] {
        folder = folder
            .child(name, false)
            .map_err(|error| format!("Saved model folder is unavailable: {error}"))?
            .ok_or("Saved model geometry is missing: the library has no models/assets folder.")?;
    }
    let name = format!("{}.step", record.geometry.sha256);
    let file = folder
        .open_file(&name)
        .map_err(|error| format!("Saved model geometry is unavailable: {error}"))?
        .ok_or("Saved model geometry is missing from the library.")?;
    let size = record.geometry.size_bytes;
    if file.metadata().map_err(|error| error.to_string())?.len() != size {
        return Err("Saved model geometry size does not match the selected revision.".into());
    }
    let mut bytes = Vec::new();
    file.take(size + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() as u64 != size {
        return Err("Saved model geometry size changed while reading the selected revision.".into());
    }
    if format!("{:x}", Sha256::digest(&bytes)) != record.geometry.sha256 {
        return Err("Saved model geometry hash does not match the selected revision.".into());
    }
    Ok(bytes)
}
