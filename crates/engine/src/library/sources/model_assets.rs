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
    pub fn verified_model_asset(&self, record: &ModelRecord) -> Result<Arc<[u8]>, ModelAssetError> {
        use std::task::{Context, Poll, Waker};
        let meter = super::WorkMeter::unlimited();
        let future = self.verified_model_asset_cooperative(record, &meter);
        match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(ModelAssetError::Missing("Unexpected suspension while reading a model.".into())),
        }
    }

    /// Use the same source order and diagnostics on both hosts. A browser can suspend
    /// between library reads and during verification of a large newly pinned model.
    pub(crate) async fn verified_model_asset_cooperative(
        &self,
        record: &ModelRecord,
        meter: &super::WorkMeter,
    ) -> Result<Arc<[u8]>, ModelAssetError> {
        const CHUNK: usize = 256 * 1024;
        let mut problems = Vec::new();
        let mut mismatch = false;
        for (_, source) in self.sources.iter().filter(|(id, _)| self.source_available(id)) {
            let Some(ModelReader(read)) = &source.model_reader else { continue };
            meter.charge(1).await;
            match read(record) {
                Ok(bytes) => {
                    if bytes.len() as u64 == record.geometry.size_bytes {
                        let mut hash = Sha256::new();
                        for chunk in bytes.chunks(CHUNK) {
                            meter.charge(1).await;
                            hash.update(chunk);
                        }
                        if format!("{:x}", hash.finalize()) == record.geometry.sha256 {
                            meter.charge(1).await;
                            return Ok(Arc::from(bytes));
                        }
                    }
                    mismatch = true;
                    problems.push(format!("{} has bytes that differ from the record", source.library()));
                }
                Err(error) => problems.push(format!("{}: {error}", source.library())),
            }
        }
        let message = if problems.is_empty() { "no installed library folder holds them".into() } else { problems.join("; ") };
        Err(if mismatch { ModelAssetError::Mismatch(message) } else { ModelAssetError::Missing(message) })
    }
}
