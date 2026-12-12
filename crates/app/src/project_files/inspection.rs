//! What live clients learn about the project's file: its location, the running job and how the
//! last one ended.

use pcbcraft_engine::Session;
use serde_json::{Value, json};

use super::ProjectFiles;

/// How a finished file job ended: `succeeded`, `failed` or `cancelled`, with the path it
/// opened or saved when known, any duplicate-reference groups captured when an open completed,
/// and the failure shown to the person.
#[derive(Debug)]
pub(super) struct Finished {
    pub(super) operation: &'static str,
    pub(super) status: &'static str,
    pub(super) path: Option<String>,
    pub(super) error: Option<String>,
    pub(super) duplicate_references: Vec<pcbcraft_engine::annotation::DuplicateReference>,
}

impl ProjectFiles {
    /// Report the open project's location and format, the running file operation and how the
    /// last one ended, so live clients can follow a save or open to completion. A client keeps
    /// the `operation.id` it started; a `last.id` beyond it means a later job replaced its result.
    /// A completed open's `last.duplicate_references` reflects the duplicate groups captured when
    /// that open finished, independent of later repairs or closing the project; live current state
    /// stays in `project.duplicate_references`.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn inspect(&self, session: &Session) -> Value {
        #[cfg(not(target_arch = "wasm32"))]
        let location = self
            .saved
            .as_ref()
            .filter(|_| self.has_location(session))
            .map(|saved| json!({"path": saved.target.path().display().to_string(), "format": saved.target.format()}));
        #[cfg(target_arch = "wasm32")]
        let location: Option<Value> = {
            let _ = session;
            None
        };
        let last = self.last.as_ref().map(|last| {
            let mut value = json!({"id": self.completed, "operation": last.operation, "status": last.status, "path": last.path, "error": last.error});
            if !last.duplicate_references.is_empty() {
                value["duplicate_references"] = json!(last.duplicate_references);
            }
            value
        });
        json!({
            "location": location,
            "operation": self.job.as_ref().map(|job| json!({"id": self.completed + 1, "kind": job.operation, "destination": job.destination})),
            "last": last,
        })
    }
}
