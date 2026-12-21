//! Authored equivalence for pin and gate swaps, independent of placements and nets.

use super::{ElectricalType, PinDefinition, SymbolUnit};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Disjoint exchange groups on one exact symbol revision. Omission grants no swaps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwapGroups {
    /// Each group names interchangeable logical terminal IDs, not pad or drawing indices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<Vec<String>>,
    /// Each group lists interchangeable unit IDs and matches their terminal roles explicitly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<Vec<GateMember>>,
}

/// One gate in an exchange group. Equal positions across members identify corresponding roles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateMember {
    /// Stable unit ID from the symbol definition.
    pub unit: String,
    /// All terminals visible on this unit, in the group's role order (not drawing order).
    pub terminals: Vec<String>,
}

impl SwapGroups {
    /// Whether this definition declares any exchange groups.
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty() && self.gates.is_empty()
    }

    /// Check that group members refer to this definition and that each exchange is unambiguous.
    pub(crate) fn validate(&self, pins: &[PinDefinition], units: &[SymbolUnit]) -> Result<(), String> {
        if self.pins.len() > pins.len() / 2 || self.gates.len() > units.len() / 2 {
            return Err("too many swap groups for this symbol".into());
        }
        let mut unit_membership = BTreeMap::<&str, u32>::new();
        let by_unit: BTreeMap<_, _> = units.iter().map(|unit| (unit.unit_id(), unit)).collect();
        let electrical_types: BTreeMap<_, _> = pins.iter().map(|pin| (pin.number.as_str(), pin.electrical_type)).collect();
        for (i, unit) in units.iter().enumerate() {
            for pin in unit.pins() {
                *unit_membership.entry(&pin.number).or_default() |= 1 << i;
            }
        }
        validate_pins(&self.pins, &electrical_types, &unit_membership)?;
        validate_gates(&self.gates, &by_unit, &electrical_types, &unit_membership)
    }

    /// Require two distinct declared terminals in the same pin group. Does not change connectivity.
    pub(crate) fn check_pins(&self, from: &str, to: &str) -> Result<(), String> {
        if from == to {
            return Err(format!("pin swap needs two distinct terminals, not {from}"));
        }
        if self.pins.iter().any(|group| group.iter().any(|id| id == from) && group.iter().any(|id| id == to)) {
            Ok(())
        } else {
            Err(format!("terminals {from} and {to} do not share a pin swap group"))
        }
    }

    /// Return the two rows of one declared gate group, suitable for an explicit terminal mapping.
    /// A caller must still resolve the physical package and check the board transaction separately.
    pub(crate) fn gate_pair(&self, from: &str, to: &str) -> Result<(&GateMember, &GateMember), String> {
        if from == to {
            return Err(format!("gate swap needs two distinct units, not {from}"));
        }
        self.gates
            .iter()
            .find_map(|group| Some((group.iter().find(|member| member.unit == from)?, group.iter().find(|member| member.unit == to)?)))
            .ok_or_else(|| format!("units {from} and {to} do not share a gate swap group"))
    }
}

/// Require disjoint terminal groups with one electrical type and the same unit appearances.
fn validate_pins(
    groups: &[Vec<String>],
    electrical_types: &BTreeMap<&str, ElectricalType>,
    unit_membership: &BTreeMap<&str, u32>,
) -> Result<(), String> {
    let mut used = BTreeSet::new();
    for group in groups {
        let [first, _, ..] = group.as_slice() else {
            return Err("a pin swap group needs at least two terminals".into());
        };
        if group.len() > electrical_types.len() {
            return Err("too many terminals in a pin swap group".into());
        }
        for terminal in group {
            let id = terminal.as_str();
            let Some(ty) = electrical_types.get(id) else {
                return Err(format!("pin swap group names unknown terminal {id}"));
            };
            if !used.insert(id) {
                return Err(format!("terminal {id} occurs more than once in pin swap groups"));
            }
            if Some(ty) != electrical_types.get(first.as_str()) || unit_membership.get(id) != unit_membership.get(first.as_str()) {
                return Err(format!("terminals {first} and {id} must have the same electrical type and unit appearances"));
            }
        }
    }
    Ok(())
}

/// Require complete, disjoint gate rows. Shared terminals must map to themselves; per-unit
/// terminals cannot be traded for shared terminals or terminals of a different electrical type.
fn validate_gates(
    groups: &[Vec<GateMember>],
    units: &BTreeMap<&str, &SymbolUnit>,
    electrical_types: &BTreeMap<&str, ElectricalType>,
    unit_membership: &BTreeMap<&str, u32>,
) -> Result<(), String> {
    let mut used = BTreeSet::new();
    for group in groups {
        let [first, _, ..] = group.as_slice() else {
            return Err("a gate swap group needs at least two units".into());
        };
        if group.len() > units.len() {
            return Err("too many units in a gate swap group".into());
        }
        for member in group {
            let id = member.unit.as_str();
            let Some(unit) = units.get(id) else {
                return Err(format!("gate swap group names unknown unit {id}"));
            };
            if !used.insert(id) {
                return Err(format!("unit {id} occurs more than once in gate swap groups"));
            }
            let invalid_row = || format!("gate swap row for unit {id} must list each of its terminals exactly once");
            if member.terminals.is_empty() || member.terminals.len() != first.terminals.len() || member.terminals.len() != unit.pins().len() {
                return Err(invalid_row());
            }
            let row: BTreeSet<_> = member.terminals.iter().map(String::as_str).collect();
            if row.len() != member.terminals.len() || unit.pins().iter().any(|pin| !row.contains(pin.number.as_str())) {
                return Err(invalid_row());
            }
            for (source, target) in first.terminals.iter().zip(&member.terminals) {
                if source == target {
                    continue;
                }
                let local = |terminal: &str| unit_membership.get(terminal).is_some_and(|mask| mask.count_ones() == 1);
                if !local(source) || !local(target) || electrical_types.get(source.as_str()) != electrical_types.get(target.as_str()) {
                    return Err(format!(
                        "gate swap row for unit {id} cannot match terminals {source} and {target}: shared terminals must stay fixed and electrical types must match"
                    ));
                }
            }
        }
    }
    Ok(())
}
