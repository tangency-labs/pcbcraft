//! Pin-table edits that change, add and remove symbol pins in every unit as one transaction.
//!
//! The Symbol Editor's pin table submits these through [`super::Action::EditPins`], the same
//! revision-checked path as other authoring edits and live MCP. Terminal renumbering is not part
//! of this transaction: it changes electrical identity and stays with [`super::Action::RemapPins`]
//! and its project review.

use super::{Item, Kind, Primitive};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One row-level change of a pin table, addressed by the owning unit and stable primitive ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case", deny_unknown_fields)]
pub enum PinChange {
    /// Replace an existing pin. The terminal number must stay the same.
    Replace { unit: String, object: u64, primitive: Primitive },
    /// Add a pin to a unit under a newly allocated primitive ID.
    Insert { unit: String, primitive: Primitive },
    /// Remove an existing pin from a unit.
    Delete { unit: String, object: u64 },
}

/// Pin metadata shared by every appearance of one terminal number across units.
#[derive(PartialEq, Eq)]
struct Shared {
    name: Option<String>,
    electrical_type: crate::schematic::ElectricalType,
    alternates: Vec<crate::schematic::AlternatePinFunction>,
    internal_pull: Option<crate::schematic::InternalPull>,
    pull_resistance_range: Option<crate::schematic::PullResistanceRange>,
}

/// Apply pin-table changes to a candidate item, allocating inserted IDs from `cursor`.
///
/// Errors leave the caller's candidate to be discarded; the session commits nothing. Rejects
/// footprint documents, an empty batch or one larger than every unit's existing pins could be
/// deleted and refilled within the per-drawing limit, a change that names an unknown unit or a
/// non-pin primitive, a second change to the same pin, and a replacement that alters the terminal
/// number. The per-unit pin limit itself is enforced by the document validation after this step.
///
/// A replacement whose name, electrical type, alternate functions or pulls differ from the pin it
/// replaces is an explicit metadata edit: that metadata is copied to all appearances of the
/// number in other units, so a terminal shared by units stays consistent. Replacements that keep
/// the pin's metadata (geometry-only edits) follow an explicit edit of the same terminal instead
/// of conflicting with it; two explicit edits that disagree are rejected. Deletions and
/// replacements apply before additions. An added pin whose number another unit already shows joins
/// that terminal and takes its metadata; an added pin with a new number keeps its own.
pub(super) fn apply(item: &mut Item, changes: Vec<PinChange>, cursor: &mut u64) -> Result<(), String> {
    if item.kind != Kind::Symbol {
        return Err("Pin table edits require a symbol document.".into());
    }
    let units = item.other_units.len() + 1;
    if changes.is_empty() || changes.len() > item.max_objects().saturating_mul(2).saturating_mul(units) {
        return Err("Choose 1 or more pin changes within the drawing limit.".into());
    }
    let mut touched = BTreeSet::new();
    let mut shared: BTreeMap<String, Shared> = BTreeMap::new();
    let mut inserts = Vec::new();
    for change in changes {
        match change {
            PinChange::Replace { unit, object, primitive } => {
                let Some((number, metadata)) = shared_metadata(&primitive) else {
                    return Err("Pin table rows can only hold pins.".into());
                };
                let objects = unit_objects(item, &unit)?;
                let Some((before, previous)) = objects.get(&object).and_then(shared_metadata) else {
                    return Err("Unknown pin in the pin table.".into());
                };
                if before != number {
                    return Err("Renumber pins through the pin remap review.".into());
                }
                if !touched.insert(object) {
                    return Err("A pin table edit changes the same pin twice.".into());
                }
                objects.insert(object, primitive);
                if metadata != previous {
                    share(&mut shared, number, metadata)?;
                }
            }
            PinChange::Insert { unit, primitive } => {
                let Some((number, metadata)) = shared_metadata(&primitive) else {
                    return Err("Pin table rows can only hold pins.".into());
                };
                unit_objects(item, &unit)?;
                inserts.push((unit, number, metadata, primitive));
            }
            PinChange::Delete { unit, object } => {
                let objects = unit_objects(item, &unit)?;
                if !matches!(objects.get(&object), Some(Primitive::Pin { .. })) || !touched.insert(object) {
                    return Err("Unknown or repeated pin in the pin table.".into());
                }
                objects.remove(&object);
            }
        }
    }
    let mut existing = BTreeMap::new();
    if !inserts.is_empty() {
        for primitive in std::iter::once(&item.objects).chain(item.other_units.values()).flat_map(BTreeMap::values) {
            if let Primitive::Pin { number, .. } = primitive
                && !shared.contains_key(number)
                && !existing.contains_key(number)
                && let Some((number, metadata)) = shared_metadata(primitive)
            {
                existing.insert(number, metadata);
            }
        }
    }
    let mut added = BTreeSet::new();
    for (unit, number, metadata, primitive) in inserts {
        if !shared.contains_key(&number) {
            if let Some(current) = existing.remove(&number) {
                shared.insert(number.clone(), current);
            } else {
                added.insert(number.clone());
                shared.insert(number.clone(), metadata);
            }
        } else if added.contains(&number) {
            share(&mut shared, number, metadata)?;
        }
        let id = *cursor;
        unit_objects(item, &unit)?.insert(id, primitive);
        touched.insert(id);
        *cursor = cursor.checked_add(1).ok_or("Primitive ID limit reached.")?;
    }
    for objects in std::iter::once(&mut item.objects).chain(item.other_units.values_mut()) {
        sync(objects, &shared);
    }
    Ok(())
}

/// A direct edit on the canvas also updates the terminal's other appearances.
pub(super) fn sync_inactive_units(item: &mut Item) {
    if !item.other_units.is_empty() {
        let shared = item.objects.values().filter_map(shared_metadata).collect();
        for objects in item.other_units.values_mut() {
            sync(objects, &shared);
        }
    }
}

/// Overwrite the name, electrical type, alternates and pull settings of pins matched by
/// terminal number. Leave unmatched pins and other primitives unchanged.
fn sync(objects: &mut BTreeMap<u64, Primitive>, shared: &BTreeMap<String, Shared>) {
    for primitive in objects.values_mut() {
        if let Primitive::Pin { number, name, electrical_type, alternates, internal_pull, pull_resistance_range, .. } = primitive
            && let Some(metadata) = shared.get(number.as_str())
        {
            name.clone_from(&metadata.name);
            *electrical_type = metadata.electrical_type;
            alternates.clone_from(&metadata.alternates);
            *internal_pull = metadata.internal_pull;
            *pull_resistance_range = metadata.pull_resistance_range;
        }
    }
}

/// Record the metadata a terminal number takes, refusing a second, different value.
fn share(shared: &mut BTreeMap<String, Shared>, number: String, metadata: Shared) -> Result<(), String> {
    match shared.get(&number) {
        Some(existing) if *existing != metadata => Err(format!("Pin {number} needs the same name and type in every unit.")),
        _ => {
            shared.insert(number, metadata);
            Ok(())
        }
    }
}

/// Resolve the drawing of a unit, whether it is the active one or inactive.
fn unit_objects<'a>(item: &'a mut Item, unit: &str) -> Result<&'a mut BTreeMap<u64, Primitive>, String> {
    if item.unit == unit { Ok(&mut item.objects) } else { item.other_units.get_mut(unit).ok_or_else(|| "Unknown symbol unit.".into()) }
}

/// The terminal number and the metadata that all of its unit appearances share.
fn shared_metadata(primitive: &Primitive) -> Option<(String, Shared)> {
    match primitive {
        Primitive::Pin { number, name, electrical_type, alternates, internal_pull, pull_resistance_range, .. } => Some((
            number.clone(),
            Shared {
                name: name.clone(),
                electrical_type: *electrical_type,
                alternates: alternates.clone(),
                internal_pull: *internal_pull,
                pull_resistance_range: *pull_resistance_range,
            },
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
