//! Re-import difference between a validated pin table and an existing symbol authoring item.
//!
//! Pins are matched strictly by electrical terminal number — never by display name or position —
//! matching the explicit terminal identity rules used by pin remap (`library.preview_pin_remap`).
//! Every modified or removed pin carries the existing `(unit, object)` primitive references on
//! the symbol, and any added or removed terminal numbers set `has_terminal_number_changes` so
//! callers and the dialog can direct renumbering reviews through pin remap.

use super::{PinSide, PlannedPin, Preview};
use crate::{
    authoring::{Item, Kind, Primitive},
    schematic::{AlternatePinFunction, ElectricalType},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

/// How one pin in the re-imported table differs from the existing symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PinChangeKind {
    Added,
    Removed,
    Modified,
}

impl PinChangeKind {
    /// Human-readable label shown in the pin-table diff table.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Removed => "Removed",
            Self::Modified => "Modified",
        }
    }
}

/// Which field of an existing pin changed in the re-imported pin table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PinFieldChange {
    Name,
    ElectricalType,
    Unit,
    Side,
    Alternates,
}

/// Stable primitive reference for an existing pin on the symbol, using a canonical decimal
/// string for the primitive ID to match `library.preview_pin_remap`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExistingPinRef {
    pub unit: String,
    pub object: String,
}

/// Pin fields compared between an existing symbol and a validated pin table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinState {
    pub number: String,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    pub unit: String,
    pub side: Option<PinSide>,
    pub alternates: Vec<AlternatePinFunction>,
}

/// One pin-level difference reported when re-importing a pin table against an existing symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinChange {
    pub number: String,
    pub kind: PinChangeKind,
    pub changed_fields: Vec<PinFieldChange>,
    pub before: Option<PinState>,
    pub after: Option<PinState>,
    pub existing_objects: Vec<ExistingPinRef>,
}

/// A change to the active drawing, placement default or ordered list of drawings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnitChange<T> {
    pub before: T,
    pub after: T,
}

/// Complete read-only re-import difference against an existing symbol authoring item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SymbolDiff {
    pub existing_pin_count: usize,
    pub incoming_pin_count: usize,
    pub added_count: usize,
    pub removed_count: usize,
    pub modified_count: usize,
    pub unchanged_count: usize,
    pub has_terminal_number_changes: bool,
    pub added_units: Vec<String>,
    pub removed_units: Vec<String>,
    pub active_unit_change: Option<UnitChange<String>>,
    pub default_unit_change: Option<UnitChange<String>>,
    pub unit_order_change: Option<UnitChange<Vec<String>>>,
    pub changes: Vec<PinChange>,
}

impl SymbolDiff {
    /// True when every pin and unit in the table matches the existing symbol with no pin
    /// additions, removals or field modifications and no unit, default or order changes.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
            && self.added_units.is_empty()
            && self.removed_units.is_empty()
            && self.active_unit_change.is_none()
            && self.default_unit_change.is_none()
            && self.unit_order_change.is_none()
    }
}

impl Preview {
    /// Compute the re-import difference between this preview and an existing symbol authoring
    /// item. Returns `Ok(None)` when the table has validation findings or no rows yet, and `Err`
    /// when `item` is not a symbol document.
    pub fn diff_against(&self, item: &Item) -> Result<Option<SymbolDiff>, String> {
        if item.kind != Kind::Symbol {
            return Err("Pin-table re-import diff requires a symbol document.".into());
        }
        if !self.can_accept() {
            return Ok(None);
        }
        let plan = self.into_import_plan(0)?;
        diff_pins(item, &plan.pins).map(Some)
    }
}

struct ExistingPin {
    number: String,
    name: Option<String>,
    electrical_type: ElectricalType,
    unit: String,
    side: Option<PinSide>,
    alternates: Vec<AlternatePinFunction>,
    objects: Vec<ExistingPinRef>,
    distinct_units: BTreeSet<String>,
}

impl ExistingPin {
    fn to_state(&self) -> PinState {
        PinState {
            number: self.number.clone(),
            name: self.name.clone(),
            electrical_type: self.electrical_type,
            unit: self.unit.clone(),
            side: self.side,
            alternates: self.alternates.clone(),
        }
    }
}

/// Compare `pins` (in table order) against every pin across all units of `item`.
///
/// Pins are matched strictly by terminal number. Unchanged pins are counted in `unchanged_count`
/// and omitted from `changes`. Added and modified pins appear in table order, followed by removed
/// pins in existing unit and primitive-ID order.
pub fn diff_pins(item: &Item, pins: &[PlannedPin]) -> Result<SymbolDiff, String> {
    if item.kind != Kind::Symbol {
        return Err("Pin-table re-import diff requires a symbol document.".into());
    }
    let mut incoming_unit_by_number = BTreeMap::new();
    for pin in pins {
        if incoming_unit_by_number.insert(pin.number.as_str(), pin.unit.as_str()).is_some() {
            return Err(format!("Pin number '{}' appears more than once.", pin.number));
        }
    }

    let mut existing_unit_order: Vec<&str> = Vec::new();
    for unit in &item.unit_order {
        if !existing_unit_order.contains(&unit.as_str()) {
            existing_unit_order.push(unit.as_str());
        }
    }
    if !existing_unit_order.contains(&item.unit.as_str()) {
        existing_unit_order.push(item.unit.as_str());
    }
    for unit in item.other_units.keys() {
        if !existing_unit_order.contains(&unit.as_str()) {
            existing_unit_order.push(unit.as_str());
        }
    }

    let mut existing_by_number: BTreeMap<&str, ExistingPin> = BTreeMap::new();
    let mut existing_order: Vec<&str> = Vec::new();
    let mut existing_unit_set: BTreeSet<&str> = BTreeSet::new();

    for &unit in &existing_unit_order {
        let objects = if unit == item.unit.as_str() { Some(&item.objects) } else { item.other_units.get(unit) };
        let Some(objects) = objects else {
            continue;
        };
        existing_unit_set.insert(unit);
        for (&object_id, primitive) in objects {
            if let Primitive::Pin { number, name, electrical_type, appearance, alternates, .. } = primitive {
                let side = appearance.as_ref().map(|a| PinSide::from_lead_orientation(a.orientation));
                let reference = ExistingPinRef { unit: unit.to_owned(), object: object_id.to_string() };
                if let Some(entry) = existing_by_number.get_mut(number.as_str()) {
                    entry.objects.push(reference);
                    if entry.alternates.is_empty() && !alternates.is_empty() {
                        entry.alternates.clone_from(alternates);
                    }
                    // Shared terminals may face different sides. Keep the surviving unit's
                    // appearance for both the comparison and the reported before state.
                    if entry.distinct_units.insert(unit.to_owned()) && incoming_unit_by_number.get(number.as_str()) == Some(&unit) {
                        unit.clone_into(&mut entry.unit);
                        entry.side = side;
                    }
                } else {
                    existing_order.push(number.as_str());
                    let mut distinct_units = BTreeSet::new();
                    distinct_units.insert(unit.to_owned());
                    existing_by_number.insert(
                        number.as_str(),
                        ExistingPin {
                            number: number.clone(),
                            name: name.clone(),
                            electrical_type: *electrical_type,
                            unit: unit.to_owned(),
                            side,
                            alternates: alternates.clone(),
                            objects: vec![reference],
                            distinct_units,
                        },
                    );
                }
            }
        }
    }

    let mut incoming_units: Vec<String> = Vec::new();
    let mut incoming_unit_set: BTreeSet<&str> = BTreeSet::new();
    let mut changes: Vec<PinChange> = Vec::new();
    let mut added_count = 0usize;
    let mut modified_count = 0usize;
    let mut unchanged_count = 0usize;

    for pin in pins {
        if incoming_unit_set.insert(pin.unit.as_str()) {
            incoming_units.push(pin.unit.clone());
        }
        let after = PinState {
            number: pin.number.clone(),
            name: pin.name.clone(),
            electrical_type: pin.electrical_type,
            unit: pin.unit.clone(),
            side: Some(pin.side),
            // Generation replaces the symbol's pins with primary functions only.
            alternates: Vec::new(),
        };
        match existing_by_number.get(pin.number.as_str()) {
            None => {
                added_count += 1;
                changes.push(PinChange {
                    number: pin.number.clone(),
                    kind: PinChangeKind::Added,
                    changed_fields: Vec::new(),
                    before: None,
                    after: Some(after),
                    existing_objects: Vec::new(),
                });
            }
            Some(existing) => {
                let mut changed_fields = Vec::new();
                if existing.name != pin.name {
                    changed_fields.push(PinFieldChange::Name);
                }
                if existing.electrical_type != pin.electrical_type {
                    changed_fields.push(PinFieldChange::ElectricalType);
                }
                if existing.unit != pin.unit || existing.distinct_units.len() > 1 {
                    changed_fields.push(PinFieldChange::Unit);
                }
                if existing.side != Some(pin.side) {
                    changed_fields.push(PinFieldChange::Side);
                }
                if existing.alternates != after.alternates {
                    changed_fields.push(PinFieldChange::Alternates);
                }
                if changed_fields.is_empty() {
                    unchanged_count += 1;
                } else {
                    modified_count += 1;
                    changes.push(PinChange {
                        number: pin.number.clone(),
                        kind: PinChangeKind::Modified,
                        changed_fields,
                        before: Some(existing.to_state()),
                        after: Some(after),
                        existing_objects: existing.objects.clone(),
                    });
                }
            }
        }
    }

    let mut removed_count = 0usize;
    for number in existing_order {
        if !incoming_unit_by_number.contains_key(number)
            && let Some(existing) = existing_by_number.get(number)
        {
            removed_count += 1;
            changes.push(PinChange {
                number: existing.number.clone(),
                kind: PinChangeKind::Removed,
                changed_fields: Vec::new(),
                before: Some(existing.to_state()),
                after: None,
                existing_objects: existing.objects.clone(),
            });
        }
    }

    let added_units = incoming_units.iter().filter(|unit| !existing_unit_set.contains(unit.as_str())).cloned().collect();
    let removed_units = existing_unit_order
        .iter()
        .copied()
        .filter(|unit| existing_unit_set.contains(unit) && !incoming_unit_set.contains(unit))
        .map(str::to_owned)
        .collect();

    // Legacy drafts without explicit order use sorted drawing keys. This also
    // normalizes the empty order stored for a single generated unit.
    if item.unit_order.is_empty() {
        existing_unit_order.sort_unstable();
    }
    // Generation selects the first incoming drawing and makes it the placement default.
    // Selecting a drawing in the editor does not change the existing placement default.
    let change_to_first = |before: &str| {
        let after = incoming_units.first()?;
        (before != after).then(|| UnitChange { before: before.to_owned(), after: after.clone() })
    };
    let active_unit_change = change_to_first(&item.unit);
    let default_unit_change = existing_unit_order.first().copied().and_then(change_to_first);
    let unit_order_change = (existing_unit_order != incoming_units)
        .then(|| UnitChange { before: existing_unit_order.into_iter().map(str::to_owned).collect(), after: incoming_units });

    Ok(SymbolDiff {
        existing_pin_count: existing_by_number.len(),
        incoming_pin_count: pins.len(),
        added_count,
        removed_count,
        modified_count,
        unchanged_count,
        has_terminal_number_changes: added_count > 0 || removed_count > 0,
        added_units,
        removed_units,
        active_unit_change,
        default_unit_change,
        unit_order_change,
        changes,
    })
}
