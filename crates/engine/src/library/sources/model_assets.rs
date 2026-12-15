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

impl Catalog {
    /// Read a model's bytes from the first available library that supplies bytes matching the
    /// record's size and SHA-256. Bytes that differ are refused, never substituted.
    pub fn model_asset(&self, record: &ModelRecord) -> Result<Arc<[u8]>, String> {
        let mut problems = Vec::new();
        for (_, source) in self.sources.iter().filter(|(id, _)| self.source_available(id)) {
            let Some(ModelReader(read)) = &source.model_reader else { continue };
            match read(record) {
                Ok(bytes)
                    if bytes.len() as u64 == record.geometry.size_bytes && format!("{:x}", Sha256::digest(&bytes)) == record.geometry.sha256 =>
                {
                    return Ok(Arc::from(bytes));
                }
                Ok(_) => problems.push(format!("{} has bytes that differ from the record", source.library())),
                Err(error) => problems.push(format!("{}: {error}", source.library())),
            }
        }
        Err(if problems.is_empty() { "no installed library folder holds them".into() } else { problems.join("; ") })
    }
}
