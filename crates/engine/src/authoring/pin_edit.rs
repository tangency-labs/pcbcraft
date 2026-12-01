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
type Shared = (Option<String>, crate::schematic::ElectricalType, Vec<crate::schematic::AlternatePinFunction>);

/// Apply pin-table changes to a candidate item, allocating inserted IDs from `cursor`.
///
/// Errors leave the caller's candidate to be discarded; the session commits nothing. Rejects
/// footprint documents, an empty batch or one larger than the drawing limit, a change that
/// names an unknown unit or a non-pin primitive, a second change to the same pin, and a replacement
/// that alters the terminal number. Name, electrical type and alternate functions of every changed
/// pin are copied to all appearances of that number in other units, so a terminal shared by units
/// stays consistent; two changes that disagree on that metadata are rejected. Deletions and
/// replacements apply before additions. An added pin whose number another unit already shows joins
/// that terminal and takes its metadata; an added pin with a new number keeps its own.
pub(super) fn apply(item: &mut Item, changes: Vec<PinChange>, cursor: &mut u64) -> Result<(), String> {
    if item.kind != Kind::Symbol {
        return Err("Pin table edits require a symbol document.".into());
    }
    if changes.is_empty() || changes.len() > item.max_objects() {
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
                let Some(Primitive::Pin { number: before, .. }) = objects.get(&object) else {
                    return Err("Unknown pin in the pin table.".into());
                };
                if *before != number {
                    return Err("Renumber pins through the pin remap review.".into());
                }
                if !touched.insert(object) {
                    return Err("A pin table edit changes the same pin twice.".into());
                }
                objects.insert(object, primitive);
                share(&mut shared, number, metadata)?;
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
    let mut added = BTreeSet::new();
    for (unit, number, metadata, primitive) in inserts {
        if !shared.contains_key(&number) {
            let current = std::iter::once(&item.objects)
                .chain(item.other_units.values())
                .flat_map(BTreeMap::values)
                .find_map(|pin| shared_metadata(pin).filter(|(existing, _)| *existing == number));
            if let Some((_, current)) = current {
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
        for primitive in objects.values_mut() {
            if let Primitive::Pin { number, name, electrical_type, alternates, .. } = primitive
                && let Some((shared_name, shared_type, shared_alternates)) = shared.get(number.as_str())
            {
                name.clone_from(shared_name);
                *electrical_type = *shared_type;
                alternates.clone_from(shared_alternates);
            }
        }
    }
    Ok(())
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
        Primitive::Pin { number, name, electrical_type, alternates, .. } => {
            Some((number.clone(), (name.clone(), *electrical_type, alternates.clone())))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
