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
//!   joined, split or kept together under another name, as `schematic.align_symbols` reports
//!   in `connectivity_changes`, with the nets of a join or split counted in `from_count` or
//!   `into_count`;
//! - `net_ids`: persistent net identities that stopped being active (retired, made
//!   ambiguous) or became active, each with the net name it had.
//!
//! The report is bounded as a whole: at most [`MAX_REPORTED_NET_CHANGES`] rows per list, at
//! most [`MAX_REPORTED_DETAIL`] names or identities inside one row, and at most
//! [`MAX_REPORT_BYTES`] of compact JSON for both lists together. Each list gives its total
//! `count`, each row the total of its nested list, and a list's `truncated` is true when rows
//! or nested entries were left out of it. Entries past a limit are counted, not built. With `dry_run: true` the same commands plan, prepare and report the edit
//! without publishing it: the revision, Undo/Redo and the edit observer stay as they were.
//! Moves keep their connections by default; the report is how a caller notices when one did not.

use super::align::{ConnectivityChange, ConnectivityDiff};
use crate::{CommandError, Project, Session, nets::State};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// The most rows each `net_changes` list carries; further rows are only counted.
pub const MAX_REPORTED_NET_CHANGES: usize = 256;

/// The most net names or identities one row carries in `from`, `into`, `successors` or
/// `branches`; further ones are only counted.
pub const MAX_REPORTED_DETAIL: usize = 32;

/// The most compact JSON bytes one `net_changes` report takes, both lists together.
pub const MAX_REPORT_BYTES: usize = 64 << 10;

/// Bytes of [`MAX_REPORT_BYTES`] kept for the report around its rows: the keys, counts and flags.
const ENVELOPE_BYTES: usize = 256;

/// Whether `command` is a schematic move or transform that reports `net_changes` from
/// `execute` and accepts `dry_run`.
pub fn reports_net_changes(command: &str) -> bool {
    matches!(
        command,
        crate::MOVE_ITEMS | crate::MIRROR_ITEMS | crate::ROTATE_ITEMS | crate::MOVE_SYMBOL | crate::ROTATE_SYMBOL | crate::MIRROR_SYMBOL
    )
}

/// Whether `params` ask a net-reporting schematic move (see [`reports_net_changes`]) only to be
/// planned and reported.
pub fn is_dry_run(command: &str, params: &Value) -> bool {
    reports_net_changes(command) && crate::board::transform::is_dry_run(params)
}

/// One bounded list of a report, built row by row against a share of the report's byte budget.
struct ReportList {
    /// Compact JSON bytes still available to rows and their nested entries.
    bytes_left: usize,
    /// A row did not fit, so the list stays a prefix and later rows are only counted.
    full: bool,
    count: usize,
    truncated: bool,
    changes: Vec<Value>,
}

impl ReportList {
    fn new(bytes_left: usize) -> Self {
        Self { bytes_left, full: false, count: 0, truncated: false, changes: Vec::new() }
    }

    /// Charge `value` and a list separator to the budget. A value that does not fit returns
    /// false and leaves the budget unchanged.
    fn charge(&mut self, value: &Value) -> bool {
        match self.bytes_left.checked_sub(value.to_string().len() + 1) {
            Some(left) => {
                self.bytes_left = left;
                true
            }
            None => false,
        }
    }

    /// Count one row and, while the list has room, build and add it. `row` is not called for a
    /// row past [`MAX_REPORTED_NET_CHANGES`] or after one that did not fit the bytes left.
    fn push(&mut self, row: impl FnOnce() -> Value) -> bool {
        self.count += 1;
        if !self.full && self.changes.len() < MAX_REPORTED_NET_CHANGES {
            let row = row();
            if self.charge(&row) {
                self.changes.push(row);
                return true;
            }
            self.full = true;
        }
        self.truncated = true;
        false
    }

    /// Like [`Self::push`], for a row with a nested list: `field` holds the first
    /// [`MAX_REPORTED_DETAIL`] of `entries` that fit the bytes left, and `count_field` their
    /// total `count`. Entries past either limit are never read.
    fn push_with(
        &mut self,
        field: &'static str,
        count_field: &'static str,
        count: usize,
        entries: impl Iterator<Item = Value>,
        row: impl FnOnce() -> Value,
    ) {
        let added = self.push(|| {
            let mut row = row();
            row[field] = json!([]);
            row[count_field] = json!(count);
            row
        });
        if !added {
            return;
        }
        let mut carried = Vec::new();
        for entry in entries.take(MAX_REPORTED_DETAIL) {
            if !self.charge(&entry) {
                break;
            }
            carried.push(entry);
        }
        self.truncated |= carried.len() < count;
        if let Some(row) = self.changes.last_mut() {
            row[field] = Value::Array(carried);
        }
    }

    fn into_value(self) -> Value {
        json!({"count": self.count, "truncated": self.truncated, "changes": self.changes})
    }
}

/// Compare `before` and `after`, two whole projects of the same document, and build the
/// `net_changes` report within [`MAX_REPORT_BYTES`]. `sheet` is the `sheet` parameter of the
/// edit, naming the sheet whose connectivity is compared (the root sheet when `None`). An
/// unknown sheet compares nothing there, since the edit itself refuses it. Identical projects
/// give empty lists without computing connectivity. Connectivity rows take at most half of the
/// bytes and identity rows what is left, so neither list can crowd out the other.
pub(crate) fn report(before: &Project, after: &Project, sheet: Option<&str>) -> Value {
    let total = MAX_REPORT_BYTES - ENVELOPE_BYTES;
    let mut connectivity = ReportList::new(total / 2);
    if std::ptr::eq(before, after) {
        return json!({"connectivity": connectivity.into_value(), "net_ids": ReportList::new(0).into_value()});
    }
    if let Some((old, new)) = before.resolve_sheet(sheet).ok().and_then(|target| Some((before.for_sheet(target)?, after.for_sheet(target)?))) {
        connectivity_rows(&old, &new, &mut connectivity);
    }
    let mut net_ids = ReportList::new(total - total / 2 + connectivity.bytes_left);
    identity_rows(before, after, &mut net_ids);
    json!({"connectivity": connectivity.into_value(), "net_ids": net_ids.into_value()})
}

/// Add every join, split and rename between two projections of one sheet to `list`, naming at
/// most [`MAX_REPORTED_DETAIL`] nets of each join or split and giving their total.
fn connectivity_rows(before: &Project, after: &Project, list: &mut ReportList) {
    for change in ConnectivityDiff::new(before, after).changes() {
        match change {
            ConnectivityChange::Joined { net, from } => {
                list.push_with("from", "from_count", from.len(), from.names().map(Value::from), || json!({"change": "joined", "net": net}));
            }
            ConnectivityChange::Split { net, into } => {
                list.push_with("into", "into_count", into.len(), into.names().map(Value::from), || json!({"change": "split", "net": net}));
            }
            ConnectivityChange::Renamed { from, to } => {
                list.push(|| json!({"change": "renamed", "from": from, "to": to}));
            }
        }
    }
}

/// Add the persistent net identities whose authority changed between `before` and `after` to
/// `list`, in UUID order: every identity active before and not after (`retired` with its reason
/// and successors, `ambiguous` with its candidate branches, or `removed` when the record is
/// gone), then every identity active after and not before (`added`). Each row names the net
/// as it read where the identity was active, or `null` when no current net carries it. Nested
/// identities are limited like the names in [`connectivity_rows`].
fn identity_rows(before: &Project, after: &Project, list: &mut ReportList) {
    if Arc::ptr_eq(&before.net_registry.records, &after.net_registry.records) {
        return;
    }
    let active = |project: &Project| -> BTreeSet<Uuid> {
        project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).map(|record| record.id).collect()
    };
    let (old, new) = (active(before), active(after));
    let ended: Vec<_> = old.difference(&new).copied().collect();
    let started: Vec<_> = new.difference(&old).copied().collect();
    // Only identities that can still get a row need their names resolved.
    let old_names = names(before, &ended.iter().copied().take(MAX_REPORTED_NET_CHANGES).collect());
    let room = MAX_REPORTED_NET_CHANGES.saturating_sub(ended.len());
    let new_names = names(after, &started.iter().copied().take(room).collect());
    for id in ended {
        let row = |change: &str| json!({"id": id, "name": old_names.get(&id), "change": change});
        match after.net_registry.record(id).map(|record| &record.state) {
            Some(State::Retired { reason, successors, .. }) => {
                let entries = successors.iter().map(|id| json!(id));
                list.push_with("successors", "successors_count", successors.len(), entries, || {
                    let mut row = row("retired");
                    row["reason"] = json!(reason);
                    row
                });
            }
            Some(State::Ambiguous { branches, .. }) => {
                let entries = branches.iter().map(|id| json!(id));
                list.push_with("branches", "branches_count", branches.len(), entries, || row("ambiguous"));
            }
            // Active cannot occur: `ended` holds only identities not active after.
            Some(State::Active {}) | None => {
                list.push(|| row("removed"));
            }
        }
    }
    for id in started {
        list.push(|| json!({"id": id, "name": new_names.get(&id), "change": "added"}));
    }
}

/// The readable net name of each persistent identity of `wanted` that is active in `project`. A
/// project whose identities cannot be resolved names none of them; the IDs are still reported.
/// Connectivity is not computed when nothing is wanted.
fn names(project: &Project, wanted: &BTreeSet<Uuid>) -> BTreeMap<Uuid, String> {
    if wanted.is_empty() {
        return BTreeMap::new();
    }
    let Ok(ids) = project.persistent_net_ids() else { return BTreeMap::new() };
    let electrical = project.electrical_connectivity();
    ids.into_iter()
        .enumerate()
        .filter_map(|(row, id)| Some((row, id.filter(|id| wanted.contains(id))?)))
        .map(|(row, id)| (id, electrical.net_name(row)))
        .collect()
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
