//! Read and prepare package-local terminal maps without changing their native representation.
use super::Package;
use crate::{
    board::definition::FootprintDefinition,
    schematic::{ElectricalType, SymbolDefinition},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One logical terminal in native symbol order. The type is the definition default, not an instance override.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinMapRow {
    pub terminal: String,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub electrical_type: ElectricalType,
    pub pads: Vec<String>,
}

/// A complete native map, with electrically unused lands separate from terminal rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinMap {
    pub rows: Vec<PinMapRow>,
    pub unconnected_pads: Vec<String>,
}

/// Choose what happens to the released land; neither policy can leave a terminal unmapped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleasedPad {
    #[default]
    Swap,
    Unconnected,
}

/// Explicit remap by package, terminal and exact pad spelling; no names or positions infer a map.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinMapEdit {
    pub package: String,
    pub terminal: String,
    pub old_pad: String,
    pub new_pad: String,
    pub released: ReleasedPad,
}
impl PinMapEdit {
    /// Publish the structural bounds used before looking up part data.
    pub fn schema() -> Value {
        let number = json!({"type":"string","minLength":1,"maxLength":8,"not":{"pattern":"[^A-Za-z0-9+_-]"}});
        let package = json!({"type":"string","minLength":1,"maxLength":64,
            "pattern":"^[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?$","not":{"pattern":"[^a-z0-9-]"}});
        json!({"type":"object","additionalProperties":false,
            "properties":{"package":package,"terminal":number,
                "old_pad":number,"new_pad":number,"released":{"enum":["swap","unconnected"]}},
            "required":["package","terminal","old_pad","new_pad","released"]})
    }

    /// Refuse malformed IDs before a catalog lookup or candidate allocation.
    pub fn validate(&self) -> Result<(), String> {
        if !crate::board::definition::valid_id(&self.package) {
            return Err("A portable package ID is required.".into());
        }
        for id in [&self.terminal, &self.old_pad, &self.new_pad] {
            crate::library::check_pin_number(id)?;
        }
        Ok(())
    }
}

/// One changed terminal's complete before/after pad lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinMapChange {
    pub terminal: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

/// Auditable delta only; a preview does not publish or edit a placed instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinMapPreview {
    pub changes: Vec<PinMapChange>,
    pub unconnected_before: Vec<String>,
    pub unconnected_after: Vec<String>,
}

impl Package {
    /// Project exact terminal names, types and pads only after the existing validator accepts the map.
    pub fn pin_map(&self, symbol: &SymbolDefinition, footprint: &FootprintDefinition) -> Result<PinMap, String> {
        self.validate_definitions(symbol, footprint)?;
        let rows = symbol
            .pins()
            .iter()
            .map(|pin| {
                let pads = self.mapping.get(&pin.number).ok_or_else(|| format!("Terminal {} has no pad mapping.", pin.number))?;
                Ok(PinMapRow { terminal: pin.number.clone(), name: pin.name.clone(), electrical_type: pin.electrical_type, pads: pads.clone() })
            })
            .collect::<Result<_, String>>()?;
        Ok(PinMap { rows, unconnected_pads: self.unconnected_pads.clone() })
    }

    /// Replace a land in its original list slot and account for its old and new owners.
    /// Both maps must pass the existing complete-map validator; no draft is changed here.
    pub(crate) fn prepare_pin_map(
        &self,
        symbol: &SymbolDefinition,
        footprint: &FootprintDefinition,
        edit: &PinMapEdit,
    ) -> Result<(Self, PinMapPreview), String> {
        self.validate_definitions(symbol, footprint)?;
        let old_index = self
            .mapping
            .get(&edit.terminal)
            .and_then(|pads| pads.iter().position(|pad| *pad == edit.old_pad))
            .ok_or_else(|| format!("Terminal {} does not own pad {}.", edit.terminal, edit.old_pad))?;
        let owner = self.mapping.iter().find_map(|(terminal, pads)| pads.iter().position(|pad| *pad == edit.new_pad).map(|i| (terminal, i)));
        let nc_slot = self.unconnected_pads.iter().position(|pad| *pad == edit.new_pad);
        if owner.is_some_and(|(terminal, _)| *terminal == edit.terminal) {
            return Err(format!("Terminal {} already owns pad {}.", edit.terminal, edit.new_pad));
        }
        let mut candidate = self.clone();
        let slot = candidate.mapping.get_mut(&edit.terminal).and_then(|pads| pads.get_mut(old_index)).ok_or("Unknown terminal.")?;
        slot.clone_from(&edit.new_pad);
        if let Some((terminal, index)) = owner {
            let pads = candidate.mapping.get_mut(terminal).ok_or("Unknown pad owner.")?;
            match edit.released {
                ReleasedPad::Swap => pads.get_mut(index).ok_or("Unknown pad owner.")?.clone_from(&edit.old_pad),
                ReleasedPad::Unconnected => {
                    if pads.len() == 1 {
                        return Err(format!("Terminal {terminal} must keep at least one pad."));
                    }
                    pads.remove(index);
                    candidate.unconnected_pads.push(edit.old_pad.clone());
                }
            }
        } else if let Some(index) = nc_slot {
            candidate.unconnected_pads.get_mut(index).ok_or("Unknown unconnected pad.")?.clone_from(&edit.old_pad);
        } else {
            return Err(format!("No footprint pad {}.", edit.new_pad));
        }
        candidate.validate_definitions(symbol, footprint)?;
        let changes = symbol
            .pins()
            .iter()
            .filter_map(|pin| {
                let before = self.mapping.get(&pin.number)?;
                let after = candidate.mapping.get(&pin.number)?;
                (before != after).then(|| PinMapChange { terminal: pin.number.clone(), before: before.clone(), after: after.clone() })
            })
            .collect();
        let preview =
            PinMapPreview { changes, unconnected_before: self.unconnected_pads.clone(), unconnected_after: candidate.unconnected_pads.clone() };
        Ok((candidate, preview))
    }
}
