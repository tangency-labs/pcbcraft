//! Catalog transactions and read-only explicit-class resolution through the shared command path.
use super::*;
use crate::{CommandError, Session};
use serde_json::{Value, json};
use std::sync::Arc;

/// Catalog discovery uses the same field ranges as native validation.
pub(crate) fn rules_schema() -> Value {
    let fields: BTreeMap<_, _> = Property::ALL
        .into_iter()
        .map(|property| {
            let (min, max) = property.range();
            (property.as_str(), json!({"type":"integer","minimum":min,"maximum":max}))
        })
        .collect();
    json!({"type":"object","properties":fields,"additionalProperties":false})
}

/// Explicit sets may be empty; repetitions are rejected at the command boundary.
pub(crate) fn set_schema() -> Value {
    json!({"type":"array","maxItems":MAX_CLASSES,"uniqueItems":true,"items":{"type":"string","format":"uuid"}})
}

/// Bound the array before deserializing UUIDs; catalog membership is checked by the resolver.
pub(crate) fn parse_set(value: &Value) -> Result<Vec<Uuid>, CommandError> {
    if value.as_array().is_some_and(|ids| ids.len() > MAX_CLASSES) {
        return Err(CommandError::InvalidParams("Class sets require unique non-nil UUIDs within the catalog limit.".into()));
    }
    let ids = Vec::<Uuid>::deserialize(value).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
    if ids.iter().any(Uuid::is_nil) || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(CommandError::InvalidParams("Class sets require unique non-nil UUIDs within the catalog limit.".into()));
    }
    Ok(ids)
}

impl Session {
    /// Author one atomic class transaction. Stale/invalid/no-op requests publish no catalog or
    /// history changes. Legacy storage is adopted only after the complete candidate validates.
    /// Removal validation and reference collection precede all candidate copies; previews do
    /// not prepare an edit.
    pub(crate) fn edit_net_class(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let removal = if command == REMOVE { Some(self.prepare_class_removal(command, params)?) } else { None };
        if removal.is_some() && params["dry_run"].as_bool() == Some(true) {
            return Ok(());
        }
        let original = self.open_project()?;
        let mut catalog = (*original.net_classes).clone();
        let mut registry = (*original.net_registry).clone();
        let id = if let Some(removal) = &removal {
            removal.source
        } else if command == CREATE {
            if catalog.definitions.len() >= MAX_CLASSES {
                return Err(CommandError::Unavailable("Net-class catalog is full.".into()));
            }
            crate::fresh_id()?
        } else {
            serde_json::from_value(params["class"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?
        };
        if let Some(removal) = removal {
            if let Some(replacement) = removal.replacement {
                for record in Arc::make_mut(&mut registry.records) {
                    for binding in &mut record.class_bindings {
                        if binding.class == id {
                            binding.class = replacement;
                        }
                    }
                    record.class_bindings.sort();
                    record.class_bindings.dedup();
                }
            }
            catalog.definitions.retain(|class| class.id != id);
        } else {
            let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("Missing class name.".into()))?.to_owned();
            validate_name(&name).map_err(CommandError::InvalidParams)?;
            let rules: Rules = serde_json::from_value(params["rules"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
            validate_rules(&rules).map_err(CommandError::InvalidParams)?;
            let revision = if command == CREATE {
                1
            } else {
                let previous = catalog.get(id).ok_or_else(|| CommandError::NotFound("Unknown net class.".into()))?;
                if previous.name == name && previous.rules == rules {
                    return Ok(());
                }
                previous.revision.checked_add(1).ok_or_else(|| CommandError::CapExceeded("Class revision exhausted.".into()))?
            };
            let authored_intent = catalog.get(id).map(|class| class.authored_intent.clone()).unwrap_or_default();
            catalog.definitions.retain(|class| class.id != id);
            catalog.definitions.push(Definition { id, revision, name, rules, authored_intent });
        }
        catalog.definitions.sort_by_key(|class| class.id);
        catalog.validate().map_err(CommandError::InvalidParams)?;
        let mut candidate =
            if original.layout.is_none() { original.with_board_folders(".").map_err(CommandError::InvalidParams)? } else { original.clone() };
        if !candidate.has_sheet_occurrences() {
            candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        candidate.net_classes = Arc::new(catalog);
        if registry != *original.net_registry {
            candidate.net_registry = Arc::new(registry);
        }
        if candidate.net_registry.has_class_bindings() {
            // A catalog-only edit re-verifies the bindings against the new catalog without
            // rebuilding the net graph; any other change validates the registry in full.
            candidate.net_registry.validate_after_catalog_edit(original, &candidate).map_err(CommandError::InvalidParams)?;
        }
        self.change(candidate)
    }

    /// Return catalog/resolution data even when MCP suppresses full project inspection. Omitted
    /// board uses project built-ins, never an implicit first board. A supplied board is validated.
    pub(crate) fn net_class_query(&self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        if command == INSPECT {
            return Ok(json!({"revision":self.revision(),"net_classes":project.net_classes()}));
        }
        let classes = parse_set(&params["classes"])?;
        let board = params.get("board").map(|value| project.resolve_board(value.as_str())).transpose()?;
        let resolution = if let Some(other) = params.get("other_classes") {
            json!(project.resolve_class_clearance(&classes, &parse_set(other)?, board)?)
        } else {
            json!(project.resolve_net_classes(&classes, board)?)
        };
        Ok(json!({"revision":self.revision(),"resolution":resolution}))
    }
}
