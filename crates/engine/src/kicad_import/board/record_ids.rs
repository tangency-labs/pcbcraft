//! Identities for imported board records that carry no KiCad UUID.
//!
//! Each ID depends on the project, the record's kind, its content and how many equal records
//! came before it. Adding, removing or editing another record therefore leaves it unchanged
//! (#1110), which a shared counter stream would not.

use crate::{CommandError, board::drawing::Drawing};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Allocates content-derived record IDs for one board import.
pub(super) struct RecordIds {
    project: Uuid,
    /// How many records of each kind and content already received an ID.
    seen: BTreeMap<[u8; 32], u64>,
}

impl RecordIds {
    /// Start an import into `project`, whose ID separates the same record in two projects.
    pub(super) fn new(project: Uuid) -> Self {
        Self { project, seen: BTreeMap::new() }
    }

    /// The ID of the next record of `kind` with this `content`. Equal records differ by their
    /// occurrence index. Content should name layers as the source does, not by native layer ID,
    /// so a changed layer stack keeps the record.
    pub(super) fn id(&mut self, kind: &str, content: &impl Serialize) -> Result<Uuid, CommandError> {
        let content = serde_json::to_vec(content).map_err(|error| CommandError::Unavailable(format!("imported record identity: {error}")))?;
        let digest = Sha256::new().chain_update((kind.len() as u64).to_le_bytes()).chain_update(kind).chain_update(content).finalize().into();
        let occurrence = self.seen.entry(digest).or_default();
        let _ids = crate::id_entropy::SeededScope::new(&[b"kicad-board-record", self.project.as_bytes(), &digest, &occurrence.to_le_bytes()]);
        *occurrence += 1;
        crate::fresh_id()
    }

    /// The ID of a board drawing on `layer`, a name for its purpose and side. The drawing's own
    /// ID and native layer are ignored.
    pub(super) fn drawing(&mut self, layer: &str, drawing: &Drawing) -> Result<Uuid, CommandError> {
        let content = Drawing { id: Uuid::nil(), layer: Uuid::nil(), ..drawing.clone() };
        self.id("drawing", &(layer, content))
    }

    /// The ID of a record whose source has only an 8-digit timestamp ID, which identifies it
    /// through later edits of its content.
    pub(super) fn timestamp(&mut self, kind: &str, timestamp: &str) -> Result<Uuid, CommandError> {
        self.id("timestamp", &(kind, timestamp.to_ascii_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_records_differ_by_occurrence_and_others_do_not_shift_them() {
        let project = Uuid::from_u128(1);
        let mut ids = RecordIds::new(project);
        let first = [ids.id("track", &1).unwrap(), ids.id("track", &1).unwrap(), ids.id("track", &2).unwrap()];
        assert_ne!(first[0], first[1]);
        assert_ne!(first[0], first[2]);
        let mut again = RecordIds::new(project);
        again.id("via", &1).unwrap();
        again.id("track", &3).unwrap();
        assert_eq!(again.id("track", &2).unwrap(), first[2]);
        assert_eq!([again.id("track", &1).unwrap(), again.id("track", &1).unwrap()], first[..2]);
        assert_ne!(RecordIds::new(Uuid::from_u128(2)).id("track", &1).unwrap(), first[0]);
        assert_eq!(RecordIds::new(project).timestamp("route", "5E0A11BC").unwrap(), RecordIds::new(project).timestamp("route", "5e0a11bc").unwrap());
    }
}
