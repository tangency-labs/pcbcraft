//! Closed, flat channel circuits. The drawing stays in the project; only identities and
//! designators are allocated here. Neither a board update nor an editor command is implied.

use super::{CircuitUse, Instances, SheetOccurrence};
use crate::{
    Project, SheetTarget, WireEndpoint,
    netlist::{Netlist, TerminalRef},
    schematic::{MAX_SYMBOLS, wiring::MAX_WIRES},
    sheets::MAX_SHEETS,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// One physical or schematic-only part, shared by all units in this use. The original numeric
/// component ID serves as the definition key; the first use keeps its existing instance ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentInstance {
    pub circuit_use: Uuid,
    pub definition: u64,
    pub id: u64,
    pub reference_number: usize,
    pub reference: String,
}

impl Project {
    /// Instantiate a closed root sheet `count` times (including the original). The returned
    /// model owns its identities: retain it, rather than calling this again for another view.
    /// Resolve it against this drawing with [`Project::instance_netlist`]. A project save still
    /// writes the original single-use project, not this separate expansion of its instances.
    pub fn repeat_sheet(&self, target: SheetTarget, count: usize) -> Result<Instances, String> {
        let members = self.channel_members(target, count)?;
        let mut records = self.sheet_instances();
        let original = records.circuit_uses[0].id;
        let fresh = || crate::fresh_id().map_err(|e| e.to_string());
        // Extracting a flat root from a larger circuit must not move the other roots into it.
        let first = if self.sheets.len() == 1 {
            original
        } else {
            let id = fresh()?;
            records.circuit_uses.push(CircuitUse { id });
            let root = records.sheet_occurrences.iter_mut().find(|o| o.definition == target.id()).ok_or("Missing channel root.")?;
            root.circuit_use = id;
            id
        };
        let mut used = BTreeSet::new();
        let mut numbers = BTreeMap::<&str, usize>::new();
        for part in self.components.values() {
            used.insert(part.reference.clone());
            let number = numbers.entry(part.definition.reference_prefix()).or_default();
            *number = (*number).max(part.reference_number);
            records.component_instances.push(ComponentInstance {
                circuit_use: if members.contains(&part.ordinal) { first } else { original },
                definition: part.ordinal,
                id: part.ordinal,
                reference_number: part.reference_number,
                reference: part.reference.clone(),
            });
        }
        let mut cursor = self.allocation_high_water();
        for _ in 1..count {
            let circuit_use = fresh()?;
            records.circuit_uses.push(CircuitUse { id: circuit_use });
            records.sheet_occurrences.push(SheetOccurrence { id: fresh()?, definition: target.id(), circuit_use, parent: None, parent_slot: None });
            for &definition in &members {
                let prefix = self.components[&definition].definition.reference_prefix();
                let number = numbers.entry(prefix).or_default();
                let reference = loop {
                    *number += 1;
                    if *number > crate::MAX_REFERENCE_NUMBER {
                        return Err("Channel reference limit exceeded.".into());
                    }
                    let candidate = format!("{prefix}{number}");
                    if used.insert(candidate.clone()) {
                        break candidate;
                    }
                };
                cursor = cursor.checked_add(1).filter(|id| *id <= crate::MAX_OBJECT_ID).ok_or("Channel component ID limit exceeded.")?;
                records.component_instances.push(ComponentInstance { circuit_use, definition, id: cursor, reference_number: *number, reference });
            }
        }
        records.sheet_occurrences.sort_by_key(|o| o.id);
        self.validate_channels(&records)?;
        Ok(records)
    }

    /// Enforce closure before allocating any use, including for an empty or multi-unit sheet.
    fn channel_members(&self, target: SheetTarget, count: usize) -> Result<BTreeSet<u64>, String> {
        let sheet = self.for_sheet(target).ok_or("Unknown channel sheet.")?;
        if !sheet.subsheets.is_empty() || self.sheets.iter().any(|s| s.subsheets.iter().any(|slot| slot.child == target.id())) {
            return Err("A channel must be a flat root without child sheets.".into());
        }
        if !(2..=MAX_SHEETS).contains(&count) || self.sheets.len() + count - 1 > MAX_SHEETS {
            return Err("Channel count must include the original and fit the sheet limit.".into());
        }
        let members: BTreeSet<_> = sheet.symbols().iter().map(|s| s.component).collect();
        if self.sheets.iter().filter(|s| s.sheet_id != target.id()).any(|s| s.symbols.iter().any(|unit| members.contains(&unit.component))) {
            return Err("A channel cannot split the units of a part across circuit uses.".into());
        }
        if self.all_symbols().count() + (count - 1) * sheet.symbols().len() > MAX_SYMBOLS
            || self.components.len() + (count - 1) * members.len() > MAX_SYMBOLS
            || self.sheets.iter().map(|s| s.wires.len()).sum::<usize>() + (count - 1) * sheet.wires.len() > MAX_WIRES
        {
            return Err("Expanded channels exceed the project symbol or wire limit.".into());
        }
        Ok(members)
    }

    /// Check the explicit bindings, not the order of the serialized rows. A stale or edited
    /// expansion must never fall back to the first occurrence of a definition.
    fn validate_channels(&self, records: &Instances) -> Result<SheetTarget, String> {
        let base = self.sheet_instances();
        if records.net_registry != base.net_registry
            || records.part_group_memberships != base.part_group_memberships
            || records.sheet_occurrences.len() > MAX_SHEETS
            || records.circuit_uses.len() > MAX_SHEETS
            || records.component_instances.len() > MAX_SYMBOLS
        {
            return Err("Invalid channel model size or stale project records.".into());
        }
        let mut ids: BTreeSet<_> = self.sheets.iter().map(|s| s.sheet_id).chain([self.id, Uuid::nil()]).collect();
        if let Some(board) = self.board_target() {
            ids.insert(board.board);
        }
        let mut uses = BTreeSet::new();
        for circuit in &records.circuit_uses {
            if !ids.insert(circuit.id) {
                return Err("Invalid channel use identity.".into());
            }
            uses.insert(circuit.id);
        }
        let mut by_id = BTreeMap::new();
        for occurrence in &records.sheet_occurrences {
            if !ids.insert(occurrence.id) || !uses.contains(&occurrence.circuit_use) {
                return Err("Invalid channel occurrence.".into());
            }
            by_id.insert(occurrence.id, occurrence);
        }
        let mut originals = BTreeMap::new();
        for source in &base.sheet_occurrences {
            let row = by_id.remove(&source.id).ok_or("Missing original occurrence.")?;
            if (row.definition, row.parent, row.parent_slot) != (source.definition, source.parent, source.parent_slot) {
                return Err("Channel changes an existing sheet relationship.".into());
            }
            originals.insert(row.definition, row.circuit_use);
        }
        let definition = by_id.values().next().ok_or("No repeated occurrence.")?.definition;
        let target = SheetTarget { project: self.id, sheet: definition };
        let members = self.channel_members(target, by_id.len() + 1)?;
        let original = base.circuit_uses[0].id;
        let first = originals[&definition];
        if (first == original) != (self.sheets.len() == 1) || originals.iter().any(|(&sheet, &id)| sheet != definition && id != original) {
            return Err("Channel extraction changed another circuit use.".into());
        }
        uses.remove(&original);
        uses.remove(&first);
        let mut required = BTreeSet::new();
        for &part in self.components.keys() {
            required.insert((if members.contains(&part) { first } else { original }, part));
        }
        for row in by_id.values() {
            if row.definition != definition || row.parent.is_some() || row.parent_slot.is_some() || !uses.remove(&row.circuit_use) {
                return Err("Invalid repeated root or shared channel use.".into());
            }
            required.extend(members.iter().map(|&part| (row.circuit_use, part)));
        }
        let mut components = BTreeSet::new();
        let mut references = BTreeSet::new();
        let mut numbers = BTreeSet::new();
        let watermark = self.allocation_high_water();
        for part in &records.component_instances {
            if !required.remove(&(part.circuit_use, part.definition)) {
                return Err("Foreign or duplicate channel binding.".into());
            }
            let source = &self.components[&part.definition];
            let prefix = source.definition.reference_prefix();
            if !components.insert(part.id) || !references.insert(&part.reference) || !numbers.insert((prefix, part.reference_number)) {
                return Err("Duplicate channel part identity or designator.".into());
            }
            if part.circuit_use == original || part.circuit_use == first {
                if part.id != source.ordinal || part.reference != source.reference || part.reference_number != source.reference_number {
                    return Err("Changed original component binding.".into());
                }
            } else if part.id <= watermark
                || part.id > crate::MAX_OBJECT_ID
                || !(1..=crate::MAX_REFERENCE_NUMBER).contains(&part.reference_number)
                || part.reference != format!("{prefix}{}", part.reference_number)
            {
                return Err("Invalid channel component identity or designator.".into());
            }
        }
        if !uses.is_empty() || !required.is_empty() {
            return Err("Unused circuit or missing channel binding.".into());
        }
        Ok(target)
    }

    /// Resolve the expanded model against current definition content. Local nets get separate
    /// terminal groups, not copies of persistent registry IDs. Global labels and power symbols
    /// extend the original group, including any terminals outside the channel.
    pub fn instance_netlist(&self, records: &Instances) -> Result<Netlist, String> {
        if records == &self.sheet_instances() {
            return Ok(self.netlist()?.netlist);
        }
        let target = self.validate_channels(records)?;
        let sheet = self.for_sheet(target).ok_or("Unknown channel sheet.")?;
        let source = self.sheet_occurrence(target).ok_or("Missing source occurrence.")?;
        let graph = self.borrowed_electrical_connectivity();
        let global: BTreeSet<_> = sheet
            .net_labels()
            .iter()
            .filter(|l| l.style.global())
            .map(|l| WireEndpoint::NetLabel(l.id))
            .chain(sheet.power_terminals().map(|(end, _, _)| end))
            .filter_map(|end| graph.overview_net_index(end))
            .collect();
        let mut shared = BTreeSet::new();
        for symbol in sheet.symbols() {
            for pin in symbol.terminals() {
                if graph.net_index_for(pin).is_some_and(|index| global.contains(&index)) {
                    shared.insert(TerminalRef { part: symbol.component_id(), terminal: pin.number().to_owned() });
                }
            }
        }
        let mut result = self.netlist()?.netlist;
        let originals = result.components.len();
        let nets = result.nets.len();
        let unconnected = result.unconnected.len();
        let order: BTreeMap<_, _> = records.component_instances.iter().map(|p| (format!("component-{}", p.id), p.id)).collect();
        for occurrence in records.sheet_occurrences.iter().filter(|o| o.definition == target.id() && o.id != source.id) {
            let bindings: BTreeMap<_, _> = records
                .component_instances
                .iter()
                .filter(|p| p.circuit_use == occurrence.circuit_use)
                .map(|p| (format!("component-{}", p.definition), p))
                .collect();
            for index in 0..originals {
                let component = &result.components[index];
                let Some(part) = bindings.get(&component.id) else { continue };
                let mut instance = component.clone();
                instance.id = format!("component-{}", part.id);
                instance.reference.clone_from(&part.reference);
                for unit in &mut instance.units {
                    unit.occurrence = vec![occurrence.id];
                }
                result.components.push(instance);
            }
            let resolve = |terminal: &TerminalRef| {
                let part = bindings.get(&terminal.part)?;
                Some(TerminalRef { part: format!("component-{}", part.id), terminal: terminal.terminal.clone() })
            };
            let open: Vec<_> = result.unconnected[..unconnected].iter().filter_map(resolve).collect();
            result.unconnected.extend(open);
            for index in 0..nets {
                let net = &mut result.nets[index];
                let terminals: Vec<_> = net.terminals.iter().filter_map(resolve).collect();
                if terminals.is_empty() {
                    continue;
                }
                if net.terminals.iter().any(|pin| shared.contains(pin)) {
                    net.terminals.extend(terminals);
                } else {
                    let local = crate::netlist::Net { id: None, name: net.name.clone(), names: net.names.clone(), terminals };
                    result.nets.push(local);
                }
            }
        }
        // Keep the native netlist's numeric component and definition-pin order even if a
        // serialized model's uses or component rows were reordered.
        result.components.sort_by_key(|part| order[&part.id]);
        let mut terminal_order = BTreeMap::new();
        for part in &result.components {
            for (index, pin) in part.terminals.iter().enumerate() {
                terminal_order.insert(TerminalRef { part: part.id.clone(), terminal: pin.terminal.clone() }, (order[&part.id], index));
            }
        }
        for net in &mut result.nets {
            net.terminals.sort_by_key(|pin| terminal_order[pin]);
        }
        result.nets.sort_by_key(|net| terminal_order[&net.terminals[0]]);
        result.unconnected.sort_by_key(|pin| terminal_order[pin]);
        Ok(result)
    }
}
