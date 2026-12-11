//! Net-change reports for schematic moves and transforms over the command API.
//!
//! A schematic move can change connectivity: a disconnecting move (`disconnect: true`) leaves
//! a label's wire behind and its net unnamed, a symbol moved onto another pin joins two nets.
//! A connected grab that would pull a selected label off an unselected wire is refused
//! before any report. The commands listed by [`reports_net_changes`] therefore answer
//! `execute` with a `net_changes` report beside the revision, comparing the project before
//! and after the edit:
//!
//! - `connectivity`: groups of pins and named anchors on the addressed sheet that were
//!   joined, split or kept together under another name, in the same form that
//!   `schematic.align_symbols` reports as `connectivity_changes`;
//! - `net_ids`: persistent net identities that stopped being active (retired, made
//!   ambiguous) or became active, each with the net name it had.
//!
//! Each list holds at most [`MAX_REPORTED_NET_CHANGES`] rows, with its total `count` and a
//! `truncated` flag. With `dry_run: true` the same commands plan, prepare and report the edit
//! without publishing it: the revision, Undo/Redo and the edit observer stay as they were.
//! Moves keep their connections by default; the report is how a caller notices when one did not.

use crate::{CommandError, Project, Session, nets::State};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// The most rows each `net_changes` list carries; further rows are only counted.
pub const MAX_REPORTED_NET_CHANGES: usize = 256;

/// Whether `command` is a schematic move or transform that reports `net_changes` from
/// `execute` and accepts `dry_run`.
pub fn reports_net_changes(command: &str) -> bool {
    matches!(command, crate::MOVE_ITEMS | crate::MIRROR_ITEMS | crate::MOVE_SYMBOL | crate::ROTATE_SYMBOL | crate::MIRROR_SYMBOL)
}

/// Whether `params` ask a net-reporting schematic move (see [`reports_net_changes`]) only to be
/// planned and reported.
pub fn is_dry_run(command: &str, params: &Value) -> bool {
    reports_net_changes(command) && crate::board::transform::is_dry_run(params)
}

/// Compare `before` and `after`, two whole projects of the same document, and build the
/// `net_changes` report. `sheet` is the `sheet` parameter of the edit, naming the sheet whose
/// connectivity is compared (the root sheet when `None`). An unknown sheet compares nothing
/// there, since the edit itself refuses it. Identical projects give empty lists without
/// computing connectivity.
pub(crate) fn report(before: &Project, after: &Project, sheet: Option<&str>) -> Value {
    if std::ptr::eq(before, after) {
        return json!({"connectivity": bounded(Vec::new()), "net_ids": bounded(Vec::new())});
    }
    let connectivity = before
        .resolve_sheet(sheet)
        .ok()
        .and_then(|target| Some((before.for_sheet(target)?, after.for_sheet(target)?)))
        .map(|(old, new)| super::align::connectivity_changes(&old, &new))
        .unwrap_or_default();
    json!({"connectivity": bounded(connectivity), "net_ids": bounded(identity_changes(before, after))})
}

/// A report list: the first [`MAX_REPORTED_NET_CHANGES`] rows, their total and whether rows
/// were left out.
fn bounded(rows: Vec<Value>) -> Value {
    let count = rows.len();
    json!({
        "count": count,
        "truncated": count > MAX_REPORTED_NET_CHANGES,
        "changes": rows.into_iter().take(MAX_REPORTED_NET_CHANGES).collect::<Vec<_>>(),
    })
}

/// Persistent net identities whose authority changed between `before` and `after`, in UUID
/// order: every identity active before and not after (`retired` with its reason and
/// successors, `ambiguous` with its candidate branches, or `removed` when the record is
/// gone), then every identity active after and not before (`added`). Each row names the net
/// as it read where the identity was active, or `null` when no current net carries it.
fn identity_changes(before: &Project, after: &Project) -> Vec<Value> {
    if std::sync::Arc::ptr_eq(&before.net_registry.records, &after.net_registry.records) {
        return Vec::new();
    }
    let active = |project: &Project| -> BTreeSet<Uuid> {
        project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).map(|record| record.id).collect()
    };
    let (old, new) = (active(before), active(after));
    let ended: Vec<_> = old.difference(&new).copied().collect();
    let started: Vec<_> = new.difference(&old).copied().collect();
    if ended.is_empty() && started.is_empty() {
        return Vec::new();
    }
    let (old_names, new_names) = (names(before), names(after));
    let mut rows = Vec::with_capacity(ended.len() + started.len());
    for id in ended {
        let mut row = json!({"id": id, "name": old_names.get(&id)});
        match after.net_registry.record(id).map(|record| &record.state) {
            Some(State::Retired { reason, successors, .. }) => {
                row["change"] = json!("retired");
                row["reason"] = json!(reason);
                row["successors"] = json!(successors);
            }
            Some(State::Ambiguous { branches, .. }) => {
                row["change"] = json!("ambiguous");
                row["branches"] = json!(branches);
            }
            // Active cannot occur: `ended` holds only identities not active after.
            Some(State::Active {}) | None => row["change"] = json!("removed"),
        }
        rows.push(row);
    }
    for id in started {
        rows.push(json!({"id": id, "name": new_names.get(&id), "change": "added"}));
    }
    rows
}

/// The readable net name of each active persistent identity in `project`. A project whose
/// identities cannot be resolved names none of them; the IDs are still reported.
fn names(project: &Project) -> BTreeMap<Uuid, String> {
    let Ok(ids) = project.persistent_net_ids() else { return BTreeMap::new() };
    let electrical = project.electrical_connectivity();
    ids.into_iter().enumerate().filter_map(|(row, id)| Some((id?, electrical.net_name(row)))).collect()
}

impl Session {
    /// Run a net-reporting schematic move `id` (see [`reports_net_changes`]) and return its
    /// `net_changes` report (see [`report`]). Scope and stale-revision refusals come first, as
    /// in [`Session::apply`]. A committed edit goes through [`Session::apply`], so it is
    /// published, reported to the edit observer and refused exactly as before. A dry run plans
    /// and prepares the same candidate (see [`Session::planned_sheet_edit`]) and reports it
    /// without changing the project, revision, Undo/Redo or the observer. A move that changes
    /// nothing reports empty lists.
    pub(crate) fn move_reporting_net_changes(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        self.authorize_command(id)?;
        self.refuse_stale(id, params)?;
        let before = Arc::clone(self.project.as_ref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?);
        let sheet = params.get("sheet").and_then(Value::as_str);
        if is_dry_run(id, params) {
            let after = self.planned_sheet_edit(id, params)?;
            return Ok(report(&before, after.as_deref().unwrap_or(&before), sheet));
        }
        self.apply(id, params)?;
        let after = self.project.as_ref().map_or_else(|| Arc::clone(&before), Arc::clone);
        Ok(report(&before, &after, sheet))
    }
}

#[cfg(test)]
mod tests;
