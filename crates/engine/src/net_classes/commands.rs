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

/// Lowercase hyphenated class UUID, the spelling the engine writes. One spelling per class
/// ensures JSON object keys cannot duplicate one UUID in different cases or forms.
pub(super) const CLASS_ID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![\\s\\S])";

/// Sparse class-to-class clearances keyed by the other class's UUID; references are checked
/// against the catalog when the edit is validated.
pub(crate) fn clearances_schema() -> Value {
    let (min, max) = Property::ClearanceNm.range();
    let mut key = crate::non_nil_uuid_schema();
    key["pattern"] = json!(CLASS_ID_PATTERN);
    json!({
        "type": "object",
        "maxProperties": MAX_CLASSES - 1,
        "propertyNames": key,
        "additionalProperties": {"type": "integer", "minimum": min, "maximum": max}
    })
}

/// Parse typed class-to-class clearances, refusing non-canonical UUID keys, nil IDs,
/// out-of-range values, and excess entries. Accepts integer-valued JSON numbers (such as
/// `6000000.0`) at the command boundary to match the published `integer` schema; saved native
/// documents keep strict integer syntax via `unique_clearances`.
pub(crate) fn parse_clearances(value: &Value) -> Result<Clearances, CommandError> {
    let object = value.as_object().ok_or_else(|| CommandError::InvalidParams("Class-to-class clearances must be an object.".into()))?;
    if object.len() >= MAX_CLASSES {
        return Err(CommandError::InvalidParams("Class-to-class clearances require non-nil class UUIDs within the catalog limit.".into()));
    }
    let (min, max) = Property::ClearanceNm.range();
    let mut entries = Clearances::new();
    for (key, raw) in object {
        let id = Uuid::parse_str(key)
            .ok()
            .filter(|id| !id.is_nil() && id.hyphenated().to_string() == *key)
            .ok_or_else(|| CommandError::InvalidParams("Class-to-class clearance keys must be non-nil lowercase hyphenated UUIDs.".into()))?;
        let Some(spacing) = crate::board::assembly_profile::integer(raw) else {
            return Err(CommandError::InvalidParams(format!("Class-to-class clearance must be integer nanometres from {min} to {max}.")));
        };
        if !(min..=max).contains(&spacing) {
            return Err(CommandError::InvalidParams(format!("Class-to-class clearance must be integer nanometres from {min} to {max}.")));
        }
        if entries.insert(id, spacing).is_some() {
            return Err(CommandError::InvalidParams("Duplicate class-to-class clearance.".into()));
        }
    }
    Ok(entries)
}

/// Class thermal settings use the zone's own names, values and length range.
pub(crate) fn thermal_schema() -> Value {
    let length = json!({"type":"integer","minimum":track::MIN_WIDTH_NM,"maximum":track::MAX_WIDTH_NM});
    json!({"type":"object","additionalProperties":false,"properties":{
        "connection":{"enum":["thermal","solid","none"]},"thermal_gap_nm":length,"spoke_width_nm":length}})
}

/// Parse and range-check a complete replacement thermal object; `{}` clears every opinion.
/// Anything but an object is refused: serde would also read an array, so `[]` would clear.
pub(crate) fn parse_thermal(value: &Value) -> Result<Thermal, CommandError> {
    if !value.is_object() {
        return Err(CommandError::InvalidParams("thermal must be an object".into()));
    }
    let thermal: Thermal = serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    validate_thermal(&thermal).map_err(CommandError::InvalidParams)?;
    Ok(thermal)
}

/// Optional per-net maximum via count schema; `null` clears an existing limit on update.
pub(crate) fn max_via_count_schema() -> Value {
    json!({"type":["integer","null"],"minimum":0,"maximum":MAX_VIA_COUNT})
}

/// Parse and range-check an optional maximum via count; `null` clears any class opinion.
pub(crate) fn parse_max_via_count(value: &Value) -> Result<Option<u32>, CommandError> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(count) = value.as_u64() else {
        return Err(CommandError::InvalidParams(format!("max_via_count must be null or an integer from 0 to {MAX_VIA_COUNT}.")));
    };
    let count =
        u32::try_from(count).map_err(|_| CommandError::InvalidParams(format!("max_via_count must be an integer from 0 to {MAX_VIA_COUNT}.")))?;
    validate_max_via_count(Some(count)).map_err(CommandError::InvalidParams)?;
    Ok(Some(count))
}

/// Explicit sets may be empty; repetitions are rejected at the command boundary.
pub(crate) fn set_schema() -> Value {
    json!({"type":"array","maxItems":MAX_CLASSES,"uniqueItems":true,"items":{"type":"string","format":"uuid"}})
}

/// Parse typed class-set parameters; catalog membership is checked by the resolver.
pub(crate) fn parse_set(value: &Value) -> Result<Vec<Uuid>, CommandError> {
    let ids: Vec<Uuid> = serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
    if ids.len() > MAX_CLASSES || ids.iter().any(Uuid::is_nil) || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(CommandError::InvalidParams("Class sets require unique non-nil UUIDs within the catalog limit.".into()));
    }
    Ok(ids)
}

impl Session {
    /// Author one atomic class transaction. Stale/invalid/no-op requests publish no catalog or
    /// history changes. Legacy storage is adopted only after the complete candidate validates.
    /// Create and update accept an optional complete `thermal` object; update keeps the class's
    /// thermal settings when it is omitted. A thermal change only replaces the catalog, which
    /// invalidates derived zone fill; zone records and outlines are never touched.
    pub(crate) fn edit_net_class(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let original = self.open_project()?;
        let mut catalog = (*original.net_classes).clone();
        let mut registry = (*original.net_registry).clone();
        let mut board_rules = None;
        let id = if command == CREATE {
            if catalog.definitions.len() >= MAX_CLASSES {
                return Err(CommandError::Unavailable("Net-class catalog is full.".into()));
            }
            crate::fresh_id()?
        } else {
            serde_json::from_value(params["class"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?
        };
        if command == REMOVE {
            if catalog.get(id).is_none() {
                return Err(CommandError::NotFound("Unknown net class.".into()));
            }
            // Rebinding never rewrites a rule's scope: the author changes or removes the rule.
            let rules = crate::design_rules::referencing(original, id);
            if !rules.is_empty() {
                let ids: Vec<_> = rules.iter().map(Uuid::to_string).collect();
                return Err(CommandError::InvalidParams(format!(
                    "The class is named by design rule scopes; change or remove these rules first: {}.",
                    ids.join(", ")
                )));
            }
            let referrers = catalog.clearance_referrers(id);
            if !referrers.is_empty() {
                let ids: Vec<_> = referrers.iter().map(Uuid::to_string).collect();
                return Err(CommandError::InvalidParams(format!(
                    "The class is named by class-to-class clearances in {}; change those classes before removal.",
                    ids.join(", ")
                )));
            }
            let referenced = registry.records.iter().any(|record| record.class_bindings.iter().any(|binding| binding.class == id));
            if let Some(value) = params.get("rebind") {
                let replacement: Uuid = serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
                if replacement == id || catalog.get(replacement).is_none() {
                    return Err(CommandError::InvalidParams("Choose a different existing replacement class.".into()));
                }
                for record in Arc::make_mut(&mut registry.records) {
                    for binding in &mut record.class_bindings {
                        if binding.class == id {
                            binding.class = replacement;
                        }
                    }
                    record.class_bindings.sort();
                    record.class_bindings.dedup();
                }
                board_rules = original.board.rules.as_ref().and_then(|rules| rules.with_class_replaced(id, replacement));
            } else if referenced {
                return Err(CommandError::InvalidParams(
                    "The class has current or retained net assignments; explicitly rebind it before removal.".into(),
                ));
            } else if original.board.rules.as_ref().is_some_and(|rules| rules.names_class(id)) {
                return Err(CommandError::InvalidParams(
                    "A parallel run limit of the board names this class; rebind the class or change the limit before removal.".into(),
                ));
            }
            catalog.definitions.retain(|class| class.id != id);
        } else {
            let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("Missing class name.".into()))?.to_owned();
            validate_name(&name).map_err(CommandError::InvalidParams)?;
            let rules: Rules = serde_json::from_value(params["rules"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
            validate_rules(&rules).map_err(CommandError::InvalidParams)?;
            // An omitted thermal object keeps the class's current settings, so a client that
            // knows only dimensional rules cannot clear them by accident; `{}` clears them.
            let thermal = match params.get("thermal") {
                Some(value) => parse_thermal(value)?,
                None => catalog.get(id).map(|class| class.thermal).unwrap_or_default(),
            };
            // Omitted `max_via_count` keeps the current limit; `null` clears it.
            let max_via_count = match params.get("max_via_count") {
                Some(value) => parse_max_via_count(value)?,
                None => catalog.get(id).and_then(|class| class.max_via_count),
            };
            // Omitted on update keeps the existing entries; an explicit {} clears them.
            let supplied = params.get("clearance_to").map(parse_clearances).transpose()?;
            let (revision, clearance_to) = if command == CREATE {
                (1, supplied.unwrap_or_default())
            } else {
                let previous = catalog.get(id).ok_or_else(|| CommandError::NotFound("Unknown net class.".into()))?;
                let clearance_to = supplied.unwrap_or_else(|| previous.clearance_to.clone());
                if previous.name == name
                    && previous.rules == rules
                    && previous.clearance_to == clearance_to
                    && previous.thermal == thermal
                    && previous.max_via_count == max_via_count
                {
                    return Ok(());
                }
                (previous.revision.checked_add(1).ok_or_else(|| CommandError::CapExceeded("Class revision exhausted.".into()))?, clearance_to)
            };
            let authored_intent = catalog.get(id).map(|class| class.authored_intent.clone()).unwrap_or_default();
            catalog.definitions.retain(|class| class.id != id);
            catalog.definitions.push(Definition { id, revision, name, rules, authored_intent, clearance_to, thermal, max_via_count });
        }
        catalog.definitions.sort_by_key(|class| class.id);
        // Via limits, class-to-class clearances and thermal settings select the catalog format.
        catalog.format = catalog.content_format().into();
        catalog.validate().map_err(CommandError::InvalidParams)?;
        let mut candidate =
            if original.layout.is_none() { original.with_board_folders(".").map_err(CommandError::InvalidParams)? } else { original.clone() };
        if !candidate.has_sheet_occurrences() {
            candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        candidate.net_classes = Arc::new(catalog);
        if board_rules.is_some() {
            Arc::make_mut(&mut candidate.board).rules = board_rules;
        }
        if registry != *original.net_registry {
            candidate.net_registry = Arc::new(registry);
        }
        if candidate.net_registry.has_class_bindings() {
            // A catalog-only edit re-verifies the bindings against the new catalog without
            // rebuilding the net graph; any other change validates the registry in full.
            candidate.net_registry.validate_after_catalog_edit(original, &candidate).map_err(CommandError::InvalidParams)?;
        }
        let prepared = self.prepare_change(candidate)?;
        if command != REMOVE {
            // Net classes live in project.json, which the board-size preflight does not cover.
            // Check the native writer's exact limits before publishing so a saved project always
            // reopens, reusing the exact net-records proof refreshed above.
            crate::persistence::check_documents_size(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        }
        self.publish(prepared);
        Ok(())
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
