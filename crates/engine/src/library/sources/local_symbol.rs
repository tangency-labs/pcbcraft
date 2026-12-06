//! Fork and apply project-local symbol variants to one part instance without editing any external library.
use super::{Key, Kind, Provenance, Reference, ResolvedPart, inventory::Inventory, local_footprint::fork_reference};
use crate::{
    CommandError, Session,
    part_groups::part_instance_key,
    part_instances::Selection,
    schematic::{SymbolDefinition, SymbolUnit},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Validate and optionally apply a project-local symbol variant to one part instance.
/// Native part instances with an orderable MPN must clear that selection first; accepted
/// native parts derive a project-local part revision that preserves category, fixed
/// parameters, package footprints and terminal mappings while updating the symbol reference.
pub(super) fn run(session: &mut Session, params: &Value, apply: bool) -> Result<Value, CommandError> {
    let project = session.project.as_deref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
    if apply || params.get("expected_revision").is_some() {
        session.check_revision(params)?;
    }
    let instance_id = params
        .get("part_instance")
        .and_then(Value::as_str)
        .and_then(part_instance_key)
        .ok_or_else(|| CommandError::InvalidParams("Unknown part instance ID".into()))?;
    let instance = project.components.get(&instance_id).ok_or_else(|| CommandError::NotFound("Unknown part instance ID".into()))?;
    let item_value = params.get("item").ok_or_else(|| CommandError::InvalidParams("A symbol authoring item is required.".into()))?;
    let item_bytes = serde_json::to_vec(item_value).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    let item = crate::authoring::Item::decode(&item_bytes).map_err(CommandError::InvalidParams)?;
    if item.kind != crate::authoring::Kind::Symbol {
        return Err(CommandError::InvalidParams("Project-local symbol variants apply only to symbol items.".into()));
    }
    let mut native = item.export_native().map_err(CommandError::InvalidParams)?;

    let pinned = &instance.definition;
    let local_library = format!("project-{}", project.id().simple());
    let local_id = format!("symbol-{}", crate::fresh_id()?.simple());
    let origin_ref = Reference { library: pinned.library.clone(), id: pinned.id.clone(), revision: pinned.revision() };
    let provenance = Provenance { library_name: "Project-only".into(), license: item.license.clone(), origin: Some(origin_ref) };
    provenance.validate().map_err(CommandError::InvalidParams)?;
    let object = native.as_object_mut().ok_or_else(|| CommandError::InvalidParams("Exported symbol must be a JSON object.".into()))?;
    object.insert("library".into(), json!(local_library));
    object.insert("id".into(), json!(local_id));
    object.insert("revision".into(), json!(1));
    object.insert("format".into(), json!(crate::library::SYMBOL_FORMAT_V10));
    object.insert("provenance".into(), serde_json::to_value(&provenance).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
    let derived = crate::library::read_saved_copy(native).map_err(CommandError::InvalidParams)?;
    validate_connections(pinned, &derived)?;

    let origin_symbol = Key { library: pinned.library.clone(), kind: Kind::Symbol, id: pinned.id.clone(), revision: pinned.revision() };
    let local_symbol = Key { library: derived.library.clone(), kind: Kind::Symbol, id: derived.id.clone(), revision: derived.revision() };

    let (derived_selection, origin_part, local_part) = if let Some(selection) = &instance.part {
        if selection.manufacturer.is_some() {
            return Err(CommandError::InvalidParams(
                "Clear the orderable manufacturer part selection before applying a project-local symbol variant.".into(),
            ));
        }
        if selection.resolved.symbol.as_ref() != Some(pinned) {
            return Err(CommandError::InvalidParams("Placed symbol does not match the pinned native part.".into()));
        }

        let old_part = &selection.resolved.definition;
        let mut derived_part = old_part.as_ref().clone();
        derived_part.library = local_library;
        derived_part.id = format!("part-{}", crate::fresh_id()?.simple());
        derived_part.revision = 1;
        derived_part.source.reference = fork_reference(&old_part.library, &old_part.id, old_part.revision, &old_part.source.reference);
        derived_part.symbol = Some(Reference { library: derived.library.clone(), id: derived.id.clone(), revision: derived.revision() });
        derived_part.validate().map_err(CommandError::InvalidParams)?;
        for (package_id, package) in &derived_part.packages {
            let footprint = selection
                .resolved
                .footprints
                .get(package_id)
                .ok_or_else(|| CommandError::InvalidParams("Selected part package has no pinned native geometry.".into()))?;
            package.validate_definitions(&derived, footprint).map_err(CommandError::InvalidParams)?;
        }

        let derived_resolved = Arc::new(ResolvedPart {
            definition: Arc::new(derived_part),
            symbol: Some(derived.clone()),
            category: selection.resolved.category.clone(),
            footprints: selection.resolved.footprints.clone(),
        });
        let next_selection = Selection {
            resolved: derived_resolved,
            package: selection.package.clone(),
            manufacturer: None,
            requirements: selection.requirements.clone(),
        };
        next_selection.validate().map_err(CommandError::InvalidParams)?;

        let origin_key = Key { library: old_part.library.clone(), kind: Kind::Part, id: old_part.id.clone(), revision: old_part.revision };
        let local_key = Key {
            library: next_selection.resolved.definition.library.clone(),
            kind: Kind::Part,
            id: next_selection.resolved.definition.id.clone(),
            revision: next_selection.resolved.definition.revision,
        };
        (Some(next_selection), Some(origin_key), Some(local_key))
    } else {
        if let Some(assignment) = project.package_assignments().get(&instance.ordinal) {
            let pinned_footprint = project
                .assignment_definition(&assignment.key())
                .ok_or_else(|| CommandError::Unavailable("Pinned footprint definition is unavailable.".into()))?;
            crate::library::parts::mapping::validate(&assignment.mapping, &assignment.unconnected_pads, &derived, pinned_footprint)
                .map_err(CommandError::InvalidParams)?;
        }
        (None, None, None)
    };

    let delta = symbol_delta(pinned, &derived);
    let project_id = project.id();
    let instance_key = instance.id();
    let reference = instance.reference().to_owned();

    // Bound serialization validation strictly to the derived local symbol and optional derived part closure.
    let mut closure = crate::persistence::Documents::new();
    let symbol_path = format!("library/symbols/{}/{}.r{}.json", derived.library, derived.id, derived.revision());
    let symbol_bytes = crate::persistence::encode_saved_symbol(&derived).map_err(CommandError::InvalidParams)?;
    crate::part_instances::storage::insert(&mut closure, symbol_path, symbol_bytes).map_err(CommandError::InvalidParams)?;
    if let Some(next_selection) = &derived_selection {
        let mut encoding = crate::part_instances::storage::DependencyEncoding::default();
        while !encoding.step(next_selection, &mut closure).map_err(CommandError::InvalidParams)? {}
    }

    let mut candidate = project.clone();
    {
        let component = Arc::make_mut(&mut candidate.components)
            .get_mut(&instance_id)
            .ok_or_else(|| CommandError::NotFound("Unknown part instance ID".into()))?;
        component.definition = derived.clone();
        if let Some(next_selection) = derived_selection {
            component.part = Some(next_selection);
        }
    }
    for sheet in Arc::make_mut(&mut candidate.sheets) {
        if sheet.symbols.iter().any(|placement| placement.component == instance_id) {
            for placement in Arc::make_mut(&mut sheet.symbols) {
                if placement.component == instance_id {
                    let unit_index = derived
                        .units
                        .iter()
                        .position(|unit| unit.unit_id() == placement.unit_id())
                        .ok_or_else(|| CommandError::InvalidParams("Placed unit is missing from the symbol variant.".into()))?;
                    placement.definition = derived.clone();
                    placement.unit_index = unit_index;
                }
            }
        }
    }

    crate::part_instances::storage::validate_project(&candidate).map_err(CommandError::InvalidParams)?;
    Inventory::from_project(&candidate).map_err(CommandError::InvalidParams)?;

    if apply {
        session.change(candidate)?;
    }

    Ok(json!({
        "project": project_id,
        "revision": session.revision(),
        "applied": apply,
        "part_instance": instance_key,
        "reference": reference,
        "origin_symbol": origin_symbol,
        "local_symbol": local_symbol,
        "origin_part": origin_part,
        "local_part": local_part,
        "delta": delta,
    }))
}

/// Reject changes to electrical behavior or a placed unit's terminal membership or anchors.
/// A wire addresses a placement and that unit's terminal, not the aggregate terminal table.
fn validate_connections(pinned: &SymbolDefinition, derived: &SymbolDefinition) -> Result<(), CommandError> {
    let old_terminals: BTreeSet<_> = pinned.pins.iter().map(|pin| pin.number.as_str()).collect();
    let new_terminals: BTreeSet<_> = derived.pins.iter().map(|pin| pin.number.as_str()).collect();
    if old_terminals != new_terminals {
        return Err(CommandError::InvalidParams(
            "Project-local symbol variants must preserve exact terminal identities; use an explicit pin remap or part edit.".into(),
        ));
    }
    let old_units: BTreeSet<_> = pinned.units.iter().map(SymbolUnit::unit_id).collect();
    let new_units: BTreeSet<_> = derived.units.iter().map(SymbolUnit::unit_id).collect();
    if old_units != new_units {
        return Err(CommandError::InvalidParams("Project-local symbol variants must preserve exact unit identities.".into()));
    }
    if pinned.behavior != derived.behavior {
        return Err(CommandError::InvalidParams("Project-local symbol variants must preserve electrical behavior.".into()));
    }
    for old_unit in &pinned.units {
        let id = old_unit.unit_id();
        let new_unit = derived.unit(id).ok_or_else(|| CommandError::InvalidParams(format!("Unit {id} is missing from the symbol variant.")))?;
        let new_pins: BTreeMap<_, _> = new_unit.pins().iter().map(|pin| (pin.number.as_str(), pin)).collect();
        if old_unit.pins().len() != new_pins.len() || old_unit.pins().iter().any(|pin| !new_pins.contains_key(pin.number.as_str())) {
            return Err(CommandError::InvalidParams(format!("Project-local symbol variants must preserve terminal membership of unit {id}.")));
        }
        for old in old_unit.pins() {
            let new = new_pins[old.number.as_str()];
            if old.offset != new.offset {
                return Err(CommandError::InvalidParams(format!(
                    "Project-local symbol variants must preserve the connection point of terminal {} on unit {id}.",
                    old.number
                )));
            }
            if old.electrical_type != new.electrical_type || old.alternates != new.alternates {
                return Err(CommandError::InvalidParams(format!(
                    "Project-local symbol variants must preserve the electrical type and alternate functions of terminal {} on unit {id}.",
                    old.number
                )));
            }
        }
    }
    Ok(())
}

/// Summarize metadata, terminal and drawing differences between the pinned and variant symbols.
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
    for new_pin in &derived.pins {
        let Some(old_pin) = pinned.pins.iter().find(|pin| pin.number == new_pin.number) else {
            continue;
        };
        let mut entry = serde_json::Map::new();
        if old_pin.name != new_pin.name {
            entry.insert("name_changed".into(), json!({"before": old_pin.name, "after": new_pin.name}));
        }
        let mut appearance_changed_units = Vec::new();
        for new_unit in &derived.units {
            let old_appearance = pinned.unit(new_unit.unit_id()).and_then(|unit| unit.pins().iter().find(|pin| pin.number == new_pin.number));
            let new_appearance = new_unit.pins().iter().find(|pin| pin.number == new_pin.number);
            let migrated = migrated_appearances.get(&(new_unit.unit_id(), new_pin.number.as_str())).and_then(Option::as_ref);
            if let (Some(before), Some(after)) = (old_appearance, new_appearance)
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

    let drawing_changed_units: Vec<&str> = derived
        .units
        .iter()
        .filter(|new_unit| {
            pinned.units.iter().find(|unit| unit.unit_id() == new_unit.unit_id()).is_some_and(|old_unit| old_unit.drawing != new_unit.drawing)
        })
        .map(SymbolUnit::unit_id)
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
