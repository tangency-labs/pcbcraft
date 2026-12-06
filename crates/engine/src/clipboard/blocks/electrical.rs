//! Headless electrical change summary for reusable block dry-run previews.

use crate::{CommandError, Project, WireEndpoint, sheets::SchematicSheet};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Write},
};
use uuid::Uuid;

/// Upper bound on serialized JSON bytes for `block_preview.electrical` before refusal.
const MAX_REPORT_BYTES: usize = 4 << 20;

#[cfg(test)]
std::thread_local! {
    static TEST_REPORT_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Override the preview report byte cap on the current thread while a test closure runs.
#[cfg(test)]
pub(super) fn with_test_report_limit<T>(limit: usize, work: impl FnOnce() -> T) -> T {
    struct Reset(Option<usize>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_REPORT_LIMIT.with(|cell| cell.set(self.0));
        }
    }
    let previous = TEST_REPORT_LIMIT.with(|cell| cell.replace(Some(limit)));
    let _reset = Reset(previous);
    work()
}

/// Count serialized bytes while checking `MAX_REPORT_BYTES`, failing without allocating a second copy.
struct Budget(usize);

impl Write for Budget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.checked_sub(buf.len()).ok_or(io::ErrorKind::WriteZero)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reject oversized electrical previews without mutating project state.
fn too_large() -> CommandError {
    CommandError::CapExceeded("Block electrical preview exceeds 4 MiB; no project edit was applied.".into())
}

/// Charge one list item against the byte budget before retaining it.
fn append(rows: &mut Vec<Value>, row: Value, budget: &mut Budget) -> Result<(), CommandError> {
    budget.write_all(b",").map_err(|_| too_large())?;
    serde_json::to_writer(budget, &row).map_err(|_| too_large())?;
    rows.push(row);
    Ok(())
}

/// Return the owning allocated object ID of an electrical endpoint.
fn object_id(endpoint: WireEndpoint) -> u64 {
    match endpoint {
        WireEndpoint::Terminal(terminal) => terminal.symbol,
        WireEndpoint::Junction(id) | WireEndpoint::Label(id) | WireEndpoint::NetLabel(id) | WireEndpoint::SheetPin(id) => id,
    }
}

/// Summarize wires, sheet symbols, pin bindings and touched nets added by `after` over `before`.
pub(super) fn changes(before: &Project, after: &Project) -> Result<Value, CommandError> {
    #[cfg(test)]
    let max_bytes = TEST_REPORT_LIMIT.with(|cell| cell.get()).unwrap_or(MAX_REPORT_BYTES);
    #[cfg(not(test))]
    let max_bytes = MAX_REPORT_BYTES;
    changes_within(before, after, max_bytes)
}

/// Build the electrical diff within an explicit serialized byte budget.
fn changes_within(before: &Project, after: &Project, max_bytes: usize) -> Result<Value, CommandError> {
    let watermark = before.allocation_high_water();
    // Reserve fixed envelope overhead (`{"wires":[],"sheet_symbols":[],"nets":[]}` is 40 bytes).
    let mut budget = Budget(max_bytes.checked_sub(128).ok_or_else(too_large)?);
    let sheets_by_id: HashMap<Uuid, &SchematicSheet> = after.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();

    let mut wires = Vec::new();
    let mut sheet_symbols = Vec::new();
    for sheet in after.sheets.iter() {
        for wire in sheet.wires.iter().filter(|wire| wire.ordinal() > watermark) {
            let mut row = wire.inspect();
            if let Some(fields) = row.as_object_mut() {
                fields.insert("sheet".into(), json!(sheet.sheet_name));
            }
            append(&mut wires, row, &mut budget)?;
        }
        for block in sheet.subsheets.iter().filter(|block| block.id > watermark) {
            let child = sheets_by_id.get(&block.child).copied();
            let pins: Vec<_> = child
                .into_iter()
                .flat_map(|child| child.labels.iter())
                .map(|label| {
                    json!({
                        "parent": WireEndpoint::SheetPin(label.id).inspect(),
                        "child": WireEndpoint::Label(label.id).inspect(),
                        "name": label.name,
                        "direction": label.direction,
                    })
                })
                .collect();
            let row = json!({
                "id": format!("sheet-symbol-{}", block.id),
                "parent_sheet": sheet.sheet_name,
                "child_sheet": child.map_or("", |child| child.sheet_name.as_str()),
                "pins": pins,
            });
            append(&mut sheet_symbols, row, &mut budget)?;
        }
    }

    let old = before.borrowed_electrical_connectivity();
    let new = after.borrowed_electrical_connectivity();
    let mut old_groups: Option<BTreeMap<WireEndpoint, usize>> = None;
    let mut nets = Vec::new();
    for group in 0..new.nets.len() {
        if !new.endpoints(group).any(|end| object_id(end) > watermark) {
            continue;
        }
        let mut added = Vec::new();
        let mut existing = Vec::new();
        let mut origins: BTreeMap<usize, WireEndpoint> = BTreeMap::new();
        for end in new.endpoints(group) {
            let item = end.inspect();
            if object_id(end) > watermark {
                append(&mut added, item, &mut budget)?;
            } else {
                append(&mut existing, item, &mut budget)?;
                let groups = old_groups
                    .get_or_insert_with(|| (0..old.nets.len()).flat_map(|group| old.endpoints(group).map(move |end| (end, group))).collect());
                if let Some(&index) = groups.get(&end) {
                    origins.entry(index).or_insert(end);
                }
            }
        }
        let mut prior_nets = Vec::with_capacity(origins.len());
        for (index, end) in origins {
            append(&mut prior_nets, json!({"name": old.net_name(index), "endpoint": end.inspect()}), &mut budget)?;
        }
        let mut row = Map::new();
        row.insert("name".into(), json!(new.net_name(group)));
        row.insert("names".into(), json!(new.net_names(group)));
        row.insert("added_endpoints".into(), Value::Array(Vec::new()));
        row.insert("existing_endpoints".into(), Value::Array(Vec::new()));
        row.insert("prior_nets".into(), Value::Array(Vec::new()));
        // Empty containers and child rows are counted separately; move children in without re-encoding.
        budget.write_all(b",").map_err(|_| too_large())?;
        serde_json::to_writer(&mut budget, &row).map_err(|_| too_large())?;
        row.insert("added_endpoints".into(), Value::Array(added));
        row.insert("existing_endpoints".into(), Value::Array(existing));
        row.insert("prior_nets".into(), Value::Array(prior_nets));
        nets.push(Value::Object(row));
    }

    Ok(json!({
        "wires": wires,
        "sheet_symbols": sheet_symbols,
        "nets": nets,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reject rows that exceed the byte budget without retaining partial output, including UTF-8
    /// multi-byte strings and budgets below the fixed envelope reservation.
    #[test]
    fn oversized_electrical_preview_row_is_not_retained() {
        let mut rows = Vec::new();
        let mut budget = Budget(24);
        assert!(matches!(append(&mut rows, json!({"name": "ΩΩΩΩΩΩΩΩ"}), &mut budget), Err(CommandError::CapExceeded(_))));
        assert!(rows.is_empty());

        let mut session = crate::Session::default();
        session.apply("project.new", &json!({"name": "Empty"})).unwrap();
        let project = session.project().unwrap();
        assert!(matches!(changes_within(project, project, 127), Err(CommandError::CapExceeded(_))));
    }
}
