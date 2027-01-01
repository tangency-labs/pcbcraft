//! Exact 3D model bytes that an installed library can supply, found by the record's hash.

use super::{Catalog, NativeSource};
use crate::library::parts::ModelRecord;
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// A function returning one model's bytes, or why it cannot.
type ReadModel = dyn Fn(&ModelRecord) -> Result<Vec<u8>, String> + Send + Sync;

/// Reads one model's exact bytes from where its library keeps them. A folder library installs
/// one; sources loaded from documents alone have none.
#[derive(Clone)]
pub struct ModelReader(Arc<ReadModel>);

impl std::fmt::Debug for ModelReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ModelReader")
    }
}

impl NativeSource {
    /// Let Embed read model bytes through `read`. The catalog verifies what it returns.
    pub fn with_model_reader(mut self, read: impl Fn(&ModelRecord) -> Result<Vec<u8>, String> + Send + Sync + 'static) -> Self {
        self.model_reader = Some(ModelReader(Arc::new(read)));
        self
    }
}

/// Why no installed library supplied a model's exact bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelAssetError {
    /// No available library holds the bytes, or reading them failed.
    Missing(String),
    /// A library holds bytes for the record, but their size or SHA-256 differs from it.
    Mismatch(String),
}

impl std::fmt::Display for ModelAssetError {
    /// The reason alone, as [`Catalog::model_asset`] reports it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(message) | Self::Mismatch(message) => formatter.write_str(message),
        }
    }
}

impl Catalog {
    /// Read a model's bytes from the first available library that supplies bytes matching the
    /// record's size and SHA-256. Bytes that differ are refused, never substituted.
    pub fn model_asset(&self, record: &ModelRecord) -> Result<Arc<[u8]>, String> {
        self.verified_model_asset(record).map_err(|error| error.to_string())
    }

    /// As [`Catalog::model_asset`], telling a mismatch from missing bytes: when no library
    /// supplies matching bytes but at least one holds bytes that differ, the error is
    /// [`ModelAssetError::Mismatch`]; otherwise it is [`ModelAssetError::Missing`].
    ///
    /// Any library may supply the bytes, but only the record's own is expected to. A refusal from
    /// another library is left out of the error, which says instead when the record's own library
    /// is absent or was loaded without model files.
    pub fn verified_model_asset(&self, record: &ModelRecord) -> Result<Arc<[u8]>, ModelAssetError> {
        let mut problems = Vec::new();
        let mut mismatch = false;
        let mut loaded = false;
        for (_, source) in self.sources.iter().filter(|(id, _)| self.source_available(id)) {
            let own = source.library() == record.library;
            loaded |= own;
            let Some(ModelReader(read)) = &source.model_reader else { continue };
            match read(record) {
                Ok(bytes)
                    if bytes.len() as u64 == record.geometry.size_bytes && format!("{:x}", Sha256::digest(&bytes)) == record.geometry.sha256 =>
                {
                    return Ok(Arc::from(bytes));
                }
                Ok(_) => {
                    mismatch = true;
                    problems.push(format!("{} has bytes that differ from the record", source.library()));
                }
                Err(error) if own => problems.push(format!("{}: {error}", source.library())),
                Err(_) => {}
            }
        }
        let message = match (problems.is_empty(), loaded) {
            (false, _) => problems.join("; "),
            (true, true) => format!("library {} is loaded without its 3D model files", record.library),
            (true, false) => format!("library {} is not available", record.library),
        };
        Err(if mismatch { ModelAssetError::Mismatch(message) } else { ModelAssetError::Missing(message) })
    }
}
