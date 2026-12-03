//! Board references that follow a net identity retired by the same transaction.

use super::Board;
use crate::nets::NetAddress;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

/// Retarget zones and explicit via assignments whose net is a key of `successors` to its value.
/// `local` decides which via addresses belong to the current project and scope; other addresses
/// keep their saved target. Automatic vias have no target and are never given one. When nothing
/// matches, `board` stays shared and unchanged.
pub(crate) fn retarget(board: &mut Arc<Board>, successors: &BTreeMap<Uuid, Uuid>, local: impl Fn(&NetAddress) -> bool) {
    let follows = |address: &NetAddress| local(address) && successors.contains_key(&address.net);
    if !board.zones.iter().any(|zone| successors.contains_key(&zone.net))
        && !board.vias.iter().any(|via| via.net_assignment.as_ref().is_some_and(&follows))
    {
        return;
    }
    let board = Arc::make_mut(board);
    for zone in &mut board.zones {
        if let Some(next) = successors.get(&zone.net) {
            zone.net = *next;
        }
    }
    for via in &mut board.vias {
        if let Some(address) = &mut via.net_assignment
            && local(address)
            && let Some(next) = successors.get(&address.net)
        {
            address.net = *next;
        }
    }
}
