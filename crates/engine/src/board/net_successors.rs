//! Board references that follow a net identity retired by the same transaction.

use super::{Board, track::Via};
use crate::nets::NetAddress;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

/// Retarget zones and explicit via assignments whose net is a key of `successors` to its value.
/// `local` decides which via addresses belong to the current project and scope; other addresses
/// keep their saved target. Locked vias keep their saved target too, because the assignment is
/// part of the locked record; they stay on the retired identity and keep their review finding.
/// Automatic vias have no target and are never given one. When nothing matches, `board` stays
/// shared and unchanged.
pub(crate) fn retarget(board: &mut Arc<Board>, successors: &BTreeMap<Uuid, Uuid>, local: impl Fn(&NetAddress) -> bool) {
    let follows =
        |via: &Via| !via.locked && via.net_assignment.as_ref().is_some_and(|address| local(address) && successors.contains_key(&address.net));
    if !board.zones.iter().any(|zone| successors.contains_key(&zone.net)) && !board.vias.iter().any(follows) {
        return;
    }
    let board = Arc::make_mut(board);
    for zone in &mut board.zones {
        if let Some(next) = successors.get(&zone.net) {
            zone.net = *next;
        }
    }
    for via in board.vias.iter_mut().filter(|via| follows(via)) {
        if let Some(address) = &mut via.net_assignment
            && let Some(next) = successors.get(&address.net)
        {
            address.net = *next;
        }
    }
}

/// Compare an encoding restored by Undo with the one taken before the undone edit. Undo keeps
/// the higher numeric-ID watermark in `project.json` by design, so numeric IDs allocated by the
/// undone edit are never reused; every other entry field and every other document must match
/// byte for byte. A failing document is printed in full on both sides.
#[cfg(test)]
pub(crate) fn assert_restored_documents(restored: &crate::persistence::Documents, earlier: &crate::persistence::Documents) {
    use crate::persistence::ENTRY_POINT;
    assert_eq!(restored.keys().collect::<Vec<_>>(), earlier.keys().collect::<Vec<_>>());
    for (path, bytes) in earlier.iter().filter(|(path, _)| path.as_str() != ENTRY_POINT) {
        assert!(
            restored[path] == *bytes,
            "{path} differs after Undo.\nbefore:\n{}\nrestored:\n{}",
            String::from_utf8_lossy(bytes),
            String::from_utf8_lossy(&restored[path])
        );
    }
    let entry = |documents: &crate::persistence::Documents| {
        let mut entry: serde_json::Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
        entry.as_object_mut().unwrap().remove("numeric_id_high_water");
        entry
    };
    assert_eq!(entry(restored), entry(earlier));
}
