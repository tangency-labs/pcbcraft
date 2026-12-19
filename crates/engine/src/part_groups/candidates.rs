//! Read-only part-field filter previews. A filter only lists candidate part instances for
//! review; adding them to a group is an ordinary explicit `part_instances.set_groups` edit.
//! Nothing filter-based is saved, and nothing is re-derived when the project is edited or opened.
use super::part_instance_address;
use crate::{
    CommandError, Session,
    glob::{Glob, validate_pattern},
};
use serde_json::{Value, json};

/// Longest field name, matching the part-field name limit.
pub(crate) const MAX_FIELD_NAME_CHARS: usize = 64;

/// Field names follow the part-field limits: 1–64 trimmed characters without control characters.
pub(crate) fn validate_field(field: &str) -> Result<(), String> {
    if field.is_empty() || field.trim() != field || field.chars().count() > MAX_FIELD_NAME_CHARS || field.chars().any(char::is_control) {
        return Err(format!("Field names must contain 1–{MAX_FIELD_NAME_CHARS} trimmed characters without control characters."));
    }
    Ok(())
}

/// Bound synchronous result preparation independently of the larger live transport limit.
const MAX_PREVIEW_BYTES: usize = 256 * 1024;

/// Cover every validated part, even with all 64 names and the one selected value at
/// Metadata::validate's scalar limits, each scalar taking four UTF-8 bytes.
const MAX_SCAN_UNITS: usize = crate::schematic::MAX_SYMBOLS * (1 + 64 * (1 + 4 * MAX_FIELD_NAME_CHARS) + 4 * 2048);

impl Session {
    /// List every part instance whose optional field named exactly `field` has a value matching
    /// the case-sensitive `pattern`, with its current complete explicit group set, in part-instance
    /// order. The query changes no snapshot, saved bytes, history or dirty state, and keeps no filter.
    pub(crate) fn find_part_group_candidates(&self, params: &Value) -> Result<Value, CommandError> {
        let text = |name: &str| params[name].as_str().ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must be a string.")));
        let (field, pattern) = (text("field")?, text("pattern")?);
        validate_field(field).map_err(CommandError::InvalidParams)?;
        validate_pattern(pattern).map_err(CommandError::InvalidParams)?;
        let project = self.open_project()?;
        let glob = Glob::new(pattern);
        let mut result = json!({"revision":self.revision(),"field":field,"pattern":pattern,"candidates":[]});
        let mut bytes = result.to_string().len();
        let mut rows = Vec::new();
        let mut remaining = MAX_SCAN_UNITS;
        let mut charge = |units: usize| -> Result<(), CommandError> {
            remaining = remaining
                .checked_sub(units)
                .ok_or_else(|| CommandError::CapExceeded("Candidate preview exceeds the project limits for parts and optional fields.".into()))?;
            Ok(())
        };
        for (key, part) in project.part_instance_map().iter() {
            // Even `*` requires the named optional field to exist.
            charge(1)?;
            let mut selected = None;
            for entry in part.metadata.fields.values() {
                charge(1 + entry.name.len())?;
                if entry.name == field {
                    charge(entry.value.len())?;
                    selected = glob.matches(&entry.value).then_some(&entry.value);
                    break; // Optional field names are unique within a part.
                }
            }
            let Some(value) = selected else { continue };
            let groups = project.part_group_memberships().groups_of(*key);
            let row = json!({"part_instance":part_instance_address(*key),"value":value,"groups":[]});
            // Count the escaped row and its comma. Each canonical UUID inside [] adds
            // 38 bytes (36 ASCII plus quotes), with a comma between consecutive IDs.
            bytes += usize::from(!rows.is_empty()) + row.to_string().len() + groups.len() * 38 + groups.len().saturating_sub(1);
            if bytes > MAX_PREVIEW_BYTES {
                return Err(CommandError::CapExceeded("Candidate preview exceeds 256 KiB; use a narrower field value pattern.".into()));
            }
            rows.push((row, groups));
        }
        // Expand memberships only after the entire result fits. A dense refusal never
        // walks the group slices or creates a JSON string per membership.
        result["candidates"] = Value::Array(
            rows.into_iter()
                .map(|(mut row, groups)| {
                    row["groups"] = json!(groups);
                    row
                })
                .collect(),
        );
        Ok(result)
    }
}
