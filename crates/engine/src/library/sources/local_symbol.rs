//! Fork and apply a Project-only symbol variant to selected part instances without editing any
//! external library or the instances left out of the selection.
use super::{Key, Kind, Provenance, Reference, ResolvedPart, inventory::Inventory, local_footprint::fork_reference};
use crate::{
    CommandError, Session,
    board::assignment::component_ids,
    part_instances::Selection,
    schematic::{SymbolDefinition, SymbolUnit},
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Validate and optionally apply one Project-only symbol variant to every selected part instance.
///
/// Every selected instance must pin the symbol recorded in the draft's `forked_symbol` origin;
/// detached drafts without a fork origin are refused. The copy keeps every connection, as
/// [`SymbolDefinition::connection_change`] decides, preserves the effective simulation model, and
/// gets a fresh identity in the project's reserved library with the original address, revision and
/// licence recorded as provenance. A symbol-only instance pins the copy directly. A native part
/// instance gets a
/// derived Project-only part that keeps its category, requirements, packages and terminal maps,
/// one derived part per distinct original part. An orderable manufacturer selection names the
/// original part and is refused until it is cleared. An edit that breaks an existing assembly
/// variant substitution is also refused until that substitution is cleared or updated. Any
/// refusal leaves the project unchanged; Apply commits every instance in one revision-checked
/// undo step.
pub(super) fn run(session: &mut Session, params: &Value, apply: bool) -> Result<Value, CommandError> {
    let project = session.project.as_deref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
    if apply || params.get("expected_revision").is_some() {
        session.check_revision(params)?;
    }
    let ids = component_ids(&params["instances"]).ok_or_else(|| CommandError::InvalidParams("Select unique part instance IDs.".into()))?;
    let mut instances = Vec::with_capacity(ids.len());
    for id in &ids {
        let instance = project.components.get(id).ok_or_else(|| CommandError::NotFound(format!("Unknown part instance ID component-{id}")))?;
        instances.push(instance);
    }
    let item_value = params.get("item").ok_or_else(|| CommandError::InvalidParams("A symbol authoring item is required.".into()))?;
    let item_bytes = serde_json::to_vec(item_value).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    let item = crate::authoring::Item::decode(&item_bytes).map_err(CommandError::InvalidParams)?;
    if item.kind != crate::authoring::Kind::Symbol {
        return Err(CommandError::InvalidParams("Project-only symbol variants apply only to symbol items.".into()));
    }

    let pinned = instances
        .first()
        .map(|instance| instance.definition.clone())
        .ok_or_else(|| CommandError::InvalidParams("Select unique part instance IDs.".into()))?;
    if let Some(other) = instances.iter().find(|instance| instance.definition != pinned) {
        return Err(CommandError::InvalidParams(format!(
            "{} uses another symbol revision; select part instances that share one symbol.",
            other.reference()
        )));
    }
    let origin = Reference { library: pinned.library.clone(), id: pinned.id.clone(), revision: pinned.revision() };
    match &item.forked_symbol {
        None => {
            return Err(CommandError::InvalidParams(
                "This symbol draft has no fork origin; start a new copy from the placed symbol before applying a Project-only symbol variant.".into(),
            ));
        }
        Some(forked) if *forked != origin => {
            return Err(CommandError::InvalidParams(
                "This symbol draft is stale because the part instances now use another symbol; edit the current symbol again.".into(),
            ));
        }
        Some(_) => {}
    }

    let mut native = item.export_project_symbol().map_err(CommandError::InvalidParams)?;
    keep_pinned_order(&pinned, &mut native);
    let local_library = format!("project-{}", project.id().simple());
    let license = crate::authoring::Item::symbol_license(&pinned);
    let provenance = Provenance { library_name: "Project-only".into(), license, origin: Some(origin.clone()) };
    provenance.validate().map_err(CommandError::InvalidParams)?;
    let object = native.as_object_mut().ok_or_else(|| CommandError::InvalidParams("Exported symbol must be a JSON object.".into()))?;
    object.insert("library".into(), json!(local_library));
    object.insert("id".into(), json!(format!("symbol-{}", crate::fresh_id()?.simple())));
    object.insert("revision".into(), json!(1));
    object.insert("format".into(), json!(crate::library::SYMBOL_FORMAT_V13));
    object.insert("provenance".into(), serde_json::to_value(&provenance).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
    // Check wiring before adding an inferred model: its terminal requirements would mask
    // the shared diagnostic for a removed or renumbered pin. Validate the final copy too.
    let check_connections = |value| {
        let copy = crate::library::read_saved_copy(value).map_err(CommandError::InvalidParams)?;
        if let Some(reason) = pinned.connection_change(&copy) {
            return Err(CommandError::InvalidParams(format!("The symbol copy changes connections: {reason}.")));
        }
        Ok(copy)
    };
    let expected_simulation = crate::library::simulation_binding(&pinned);
    let derived = if pinned.format_version < 10
        && item.simulation.is_none()
        && let Some(binding) = &expected_simulation
    {
        check_connections(native.clone())?;
        native["simulation"] = json!(binding);
        crate::library::read_saved_copy(native).map_err(CommandError::InvalidParams)?
    } else {
        check_connections(native)?
    };
    if derived.simulation != expected_simulation {
        return Err(CommandError::InvalidParams("Project-only symbol variants cannot change the symbol's simulation model.".into()));
    }
    let local_symbol = Reference { library: derived.library.clone(), id: derived.id.clone(), revision: derived.revision() };

    let effective_assignments = project.effective_package_assignments();
    let mut derived_parts: BTreeMap<Key, Arc<ResolvedPart>> = BTreeMap::new();
    let mut selections = BTreeMap::new();
    let mut rows = Vec::with_capacity(instances.len());
    for instance in &instances {
        let (origin_part, local_part) = if let Some(selection) = &instance.part {
            if selection.manufacturer.is_some() {
                return Err(CommandError::InvalidParams(format!(
                    "{} has an orderable manufacturer part of the original part selected; clear that selection before applying a Project-only symbol variant.",
                    instance.reference()
                )));
            }
            if selection.resolved.symbol.as_ref() != Some(&pinned) {
                return Err(CommandError::InvalidParams(format!(
                    "{}: the placed symbol does not match its pinned native part.",
                    instance.reference()
                )));
            }
            let old_part = &selection.resolved.definition;
            let origin_key = Key { library: old_part.library.clone(), kind: Kind::Part, id: old_part.id.clone(), revision: old_part.revision };
            let resolved = match derived_parts.get(&origin_key) {
                Some(resolved) => resolved.clone(),
                None => {
                    let resolved = derive_part(&selection.resolved, &derived, &local_library)?;
                    derived_parts.insert(origin_key.clone(), resolved.clone());
                    resolved
                }
            };
            let local_key = Key {
                library: resolved.definition.library.clone(),
                kind: Kind::Part,
                id: resolved.definition.id.clone(),
                revision: resolved.definition.revision,
            };
            let next = Selection { resolved, package: selection.package.clone(), manufacturer: None, requirements: selection.requirements.clone() };
            next.validate().map_err(|reason| CommandError::InvalidParams(format!("{}: {reason}", instance.reference())))?;
            selections.insert(instance.ordinal, next);
            (Some(origin_key), Some(local_key))
        } else {
            if let Some(assignment) = effective_assignments.get(&instance.ordinal) {
                let footprint = project
                    .assignment_definition(&assignment.key())
                    .ok_or_else(|| CommandError::Unavailable("Pinned footprint definition is unavailable.".into()))?;
                crate::library::parts::mapping::validate(&assignment.mapping, &assignment.unconnected_pads, &derived, footprint)
                    .map_err(|reason| CommandError::InvalidParams(format!("{}: {reason}", instance.reference())))?;
            }
            (None, None)
        };
        rows.push(json!({
            "part_instance": instance.id(),
            "reference": instance.reference(),
            "origin_part": origin_part,
            "local_part": local_part,
        }));
    }
    let delta = symbol_delta(&pinned, &derived);
    let project_id = project.id();

    let mut candidate = project.clone();
    {
        let components = Arc::make_mut(&mut candidate.components);
        for id in &ids {
            let component = components.get_mut(id).ok_or_else(|| CommandError::NotFound(format!("Unknown part instance ID component-{id}")))?;
            component.definition = derived.clone();
            if let Some(selection) = selections.remove(id) {
                component.part = Some(selection);
            }
        }
    }
    let selected: BTreeSet<u64> = ids.iter().copied().collect();
    for sheet in Arc::make_mut(&mut candidate.sheets) {
        if sheet.symbols.iter().any(|placement| selected.contains(&placement.component)) {
            for placement in Arc::make_mut(&mut sheet.symbols) {
                if selected.contains(&placement.component) {
                    let unit_index = derived
                        .units
                        .iter()
                        .position(|unit| unit.unit_id() == placement.unit_id())
                        .ok_or_else(|| CommandError::InvalidParams("A placed unit is missing from the symbol variant.".into()))?;
                    placement.definition = derived.clone();
                    placement.unit_index = unit_index;
                }
            }
        }
    }

    if !candidate.assembly_variants().is_empty() {
        let candidate_assignments = candidate.effective_package_assignments();
        for variant in candidate.assembly_variants() {
            for &id in &ids {
                let Some(substitute) = variant.substitutions.get(&id) else { continue };
                let (Some(before), Some(after)) = (project.components.get(&id), candidate.components.get(&id)) else { continue };
                let broken = match (
                    crate::board::assembly::variants::terminal_mismatch(project, before, substitute),
                    crate::board::assembly::variants::terminal_mismatch(&candidate, after, substitute),
                ) {
                    (None, Some(reason)) => Some(reason),
                    _ => match (
                        crate::board::assembly::variants::mismatch(project, &effective_assignments, before, substitute),
                        crate::board::assembly::variants::mismatch(&candidate, &candidate_assignments, after, substitute),
                    ) {
                        (None, Some(reason)) => Some(reason),
                        _ => None,
                    },
                };
                if let Some(reason) = broken {
                    return Err(CommandError::InvalidParams(format!(
                        "{}: assembly variant {} substitutes this part, and this symbol edit breaks that substitution ({reason}). Clear or update the substitution with {} before applying a Project-only symbol variant.",
                        after.reference(),
                        variant.name,
                        crate::board::assembly::variants::SET_VARIANT_SUBSTITUTION,
                    )));
                }
            }
        }
    }

    if let Some(baseline) = &candidate.board.baseline {
        baseline.validate_assets(&candidate).map_err(CommandError::InvalidParams)?;
    }
    crate::part_instances::storage::validate_project(&candidate).map_err(CommandError::InvalidParams)?;
    Inventory::from_project(&candidate).map_err(CommandError::InvalidParams)?;
    // Count the actual saved set and validate the derived dependency closure the way Save does.
    crate::persistence::encode_documents(Arc::new(candidate.clone())).map_err(CommandError::InvalidParams)?;

    if apply {
        session.change(candidate)?;
    } else {
        session.prepare_change_with_relocated_anchors(candidate, &BTreeMap::new())?;
    }

    Ok(json!({
        "project": project_id,
        "revision": session.revision(),
        "applied": apply,
        "instances": rows,
        "origin_symbol": Key { library: origin.library, kind: Kind::Symbol, id: origin.id, revision: origin.revision },
        "local_symbol": Key { library: local_symbol.library, kind: Kind::Symbol, id: local_symbol.id, revision: local_symbol.revision },
        "delta": delta,
    }))
}

/// A Project-only revision of a generic part that shows `symbol`, with the same category,
/// fixed values, packages, terminal maps and models. Every package must still map the copy.
fn derive_part(resolved: &ResolvedPart, symbol: &Arc<SymbolDefinition>, library: &str) -> Result<Arc<ResolvedPart>, CommandError> {
    let old_part = &resolved.definition;
    let mut part = old_part.as_ref().clone();
    part.library = library.to_owned();
    part.id = format!("part-{}", crate::fresh_id()?.simple());
    part.revision = 1;
    part.source.reference = fork_reference(&old_part.library, &old_part.id, old_part.revision, &old_part.source.reference);
    part.symbol = Some(Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() });
    part.validate().map_err(CommandError::InvalidParams)?;
    for (package_id, package) in &part.packages {
        let footprint = resolved
            .footprints
            .get(package_id)
            .ok_or_else(|| CommandError::InvalidParams("A part package has no pinned native footprint.".into()))?;
        package.validate_definitions(symbol, footprint).map_err(CommandError::InvalidParams)?;
    }
    Ok(Arc::new(ResolvedPart {
        definition: Arc::new(part),
        symbol: Some(symbol.clone()),
        category: resolved.category.clone(),
        footprints: resolved.footprints.clone(),
        models: resolved.models.clone(),
    }))
}

/// Put the exported terminals, units and each unit's pins back in the pinned symbol's order where
/// the editor kept the same members. The editor lists terminals by where they first appear, so
/// an unchanged copy of a multi-unit symbol would otherwise read as reordered. Sets that differ
/// are left as exported for [`SymbolDefinition::connection_change`] to refuse.
fn keep_pinned_order(pinned: &SymbolDefinition, native: &mut Value) {
    /// Reorder `items` by `order` of `key` when both hold exactly the same keys.
    fn reorder(items: &mut [Value], key: &str, order: &[&str]) {
        let rank: BTreeMap<&str, usize> = order.iter().enumerate().map(|(index, id)| (*id, index)).collect();
        let ids: Option<BTreeSet<&str>> = items.iter().map(|item| item[key].as_str()).collect();
        if rank.len() == order.len() && items.len() == order.len() && ids.is_some_and(|ids| ids == rank.keys().copied().collect()) {
            items.sort_by_key(|item| item[key].as_str().and_then(|id| rank.get(id)).copied());
        }
    }
    let terminals: Vec<&str> = pinned.pins.iter().map(|pin| pin.number.as_str()).collect();
    if let Some(items) = native.get_mut("terminals").and_then(Value::as_array_mut) {
        reorder(items, "id", &terminals);
    }
    let units: Vec<&str> = pinned.units.iter().map(SymbolUnit::unit_id).collect();
    if let Some(items) = native.get_mut("units").and_then(Value::as_array_mut) {
        reorder(items, "id", &units);
        for unit in items.iter_mut() {
            let Some(old) = unit["id"].as_str().and_then(|id| pinned.unit(id)) else { continue };
            let order: Vec<&str> = old.pins().iter().map(|pin| pin.number.as_str()).collect();
            if let Some(pins) = unit.get_mut("pins").and_then(Value::as_array_mut) {
                reorder(pins, "terminal", &order);
            }
        }
    }
}

/// Summarize metadata, terminal and drawing differences between the pinned and variant symbols.
/// Legacy leads that the fork folded into a pin's appearance do not count as appearance changes.
fn symbol_delta(pinned: &SymbolDefinition, derived: &SymbolDefinition) -> Value {
    let mut fields = Vec::new();
    for (field, before, after) in [
        ("name", pinned.name.as_str(), derived.name.as_str()),
        ("default_value", pinned.default_value(), derived.default_value()),
        ("reference_prefix", pinned.reference_prefix(), derived.reference_prefix()),
    ] {
        if before != after {
            fields.push(json!({"field": field, "before": before, "after": after}));
        }
    }

    let mut migrated_appearances = BTreeMap::new();
    for old_unit in &pinned.units {
        let mut consumed = BTreeSet::new();
        for pin in old_unit.pins() {
            let migrated = pin.appearance.clone().or_else(|| crate::authoring::legacy_pin(old_unit, pin, &mut consumed));
            migrated_appearances.insert((old_unit.unit_id(), pin.number.as_str()), migrated);
        }
    }

    let mut pins = Vec::new();
    for (old_pin, new_pin) in pinned.pins.iter().zip(&derived.pins) {
        let mut entry = Map::new();
        if old_pin.name != new_pin.name {
            entry.insert("name_changed".into(), json!({"before": old_pin.name, "after": new_pin.name}));
        }
        if old_pin.internal_pull != new_pin.internal_pull {
            entry.insert("internal_pull_changed".into(), json!({"before": old_pin.internal_pull, "after": new_pin.internal_pull}));
        }
        if old_pin.pull_resistance_range != new_pin.pull_resistance_range {
            entry.insert(
                "pull_resistance_range_changed".into(),
                json!({"before": old_pin.pull_resistance_range, "after": new_pin.pull_resistance_range}),
            );
        }
        let mut appearance_changed_units = Vec::new();
        for (old_unit, new_unit) in pinned.units.iter().zip(&derived.units) {
            let before = old_unit.pins().iter().find(|pin| pin.number == new_pin.number);
            let after = new_unit.pins().iter().find(|pin| pin.number == new_pin.number);
            let migrated = migrated_appearances.get(&(old_unit.unit_id(), new_pin.number.as_str())).and_then(Option::as_ref);
            if let (Some(before), Some(after)) = (before, after)
                && before.appearance != after.appearance
                && migrated != after.appearance.as_ref()
            {
                appearance_changed_units.push(new_unit.unit_id());
            }
        }
        if !appearance_changed_units.is_empty() {
            entry.insert("appearance_changed_units".into(), json!(appearance_changed_units));
        }
        if !entry.is_empty() {
            entry.insert("terminal".into(), json!(new_pin.number));
            pins.push(Value::Object(entry));
        }
    }

    let drawing_changed_units: Vec<&str> = pinned
        .units
        .iter()
        .zip(&derived.units)
        .filter(|(old_unit, new_unit)| old_unit.drawing != new_unit.drawing)
        .map(|(_, new_unit)| new_unit.unit_id())
        .collect();

    json!({
        "fields": fields,
        "pins": pins,
        "drawing_changed_units": drawing_changed_units,
        "changed_pin_count": pins.len(),
    })
}

#[cfg(test)]
mod tests;
