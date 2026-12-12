//! Report a net that an edit leaves connected but without any authored name.
//!
//! A schematic net is named only by its labels, hierarchical labels and power symbols. When an
//! edit removes the last of them, the net falls back to its generated name. The edit is still
//! allowed; this module only describes the loss so the command reply and the editor can say so.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::Project;

/// Whether a command can remove or disconnect the last name of a net: deleting or moving a text
/// or hierarchical label, deleting a power symbol or a selection, Cut, and moving a symbol or
/// selection off its wires. A move that stays connected refuses to pull a label off a wire.
pub(crate) fn may_remove_names(id: &str, params: &Value) -> bool {
    matches!(
        id,
        super::DELETE
            | super::SET
            | crate::hierarchy::DELETE_LABEL
            | crate::hierarchy::EDIT_LABEL
            | crate::DELETE_ITEMS
            | crate::DELETE_SYMBOL
            | crate::clipboard::CUT
    ) || (matches!(id, crate::MOVE_ITEMS | crate::MOVE_SYMBOL) && params["disconnect"] == true)
}

/// A named net that an edit left with connected terminals but no authored name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetNameLoss {
    /// The net's display name before the edit.
    pub name: String,
    /// Every authored name the net had before the edit, as inspection lists its aliases.
    pub names: Vec<String>,
    /// The net's persistent ID before the edit, if the registry identified it.
    pub id: Option<Uuid>,
    /// The generated display name the continuing net has after the edit.
    pub new_name: String,
    /// The continuing net's persistent ID after the edit, if the registry identifies it.
    pub new_id: Option<Uuid>,
}

impl NetNameLoss {
    /// One sentence for a status bar or a reply. It also says when both
    /// persistent IDs are known and differ.
    pub fn message(&self) -> String {
        let id = match (self.id, self.new_id) {
            (Some(before), Some(after)) if after != before => " with a new net ID",
            _ => "",
        };
        format!("Net {} no longer has a label or power symbol and is now {}{id}. Place a label to keep its name.", self.name, self.new_name)
    }

    /// The reply record: `net`, `names`, `id`, `new_net`, `new_id` (IDs hyphenated or null) and
    /// `message`.
    pub fn to_json(&self) -> Value {
        json!({
            "net": self.name,
            "names": self.names,
            "id": self.id,
            "new_net": self.new_name,
            "new_id": self.new_id,
            "message": self.message(),
        })
    }
}

/// Compare the electrical graphs of `before` and `after` and list each net that had authored
/// names before and whose terminals continue in an unnamed net of at least two terminals after.
///
/// A net is skipped when any net holding its terminals afterwards still carries one of its old
/// names (another label kept it), when its terminals now sit in a differently named net (it was
/// renamed or joined, not left unnamed), and when no unnamed continuation of two or more
/// terminals remains (its parts were deleted or its pins are now unconnected). When the terminals
/// split across several unnamed nets, the one holding most of them is reported, the lowest graph
/// row breaking ties. IDs come from each project's registry and are `None` when it does not
/// resolve. Results follow the old graph's row order.
pub(crate) fn lost_names(before: &Project, after: &Project) -> Vec<NetNameLoss> {
    let old = before.borrowed_electrical_connectivity();
    let new = after.borrowed_electrical_connectivity();
    let mut found = Vec::new();
    for (row, terminals) in old.nets.iter().enumerate() {
        let names = old.net_names(row);
        if names.is_empty() || terminals.is_empty() {
            continue;
        }
        let mut shared = BTreeMap::<usize, usize>::new();
        for &terminal in terminals {
            if let Some(next) = new.net_index_for(terminal) {
                *shared.entry(next).or_default() += 1;
            }
        }
        if shared.keys().any(|&next| !new.net_names(next).is_empty()) {
            continue;
        }
        let continuation = shared
            .iter()
            .filter(|&(&next, _)| new.nets.get(next).is_some_and(|members| members.len() >= 2))
            .max_by_key(|&(&next, &count)| (count, std::cmp::Reverse(next)));
        if let Some((&next, _)) = continuation {
            found.push((row, next));
        }
    }
    if found.is_empty() {
        return Vec::new();
    }
    let old_ids = before.persistent_net_ids().unwrap_or_default();
    let new_ids = after.persistent_net_ids().unwrap_or_default();
    found
        .into_iter()
        .map(|(row, next)| NetNameLoss {
            name: old.net_name(row),
            names: old.net_names(row).to_vec(),
            id: old_ids.get(row).copied().flatten(),
            new_name: new.net_name(next),
            new_id: new_ids.get(next).copied().flatten(),
        })
        .collect()
}
