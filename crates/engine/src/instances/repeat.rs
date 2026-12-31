//! Closed, flat channel circuits. The drawing stays in the project; only identities and
//! designators are allocated here. Neither a board update nor an editor command is implied.

use super::{ChannelNaming, CircuitUse, DesignatorScheme, Instances, SheetOccurrence};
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
    /// Only explicitly chosen properties; absence follows the drawing.
    #[serde(default, skip_serializing_if = "super::InstanceOverrides::is_empty")]
    pub overrides: super::InstanceOverrides,
}

/// One designator change in a channel naming preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DesignatorRename {
    /// The part instance ID, which the change keeps.
    pub id: u64,
    pub from: String,
    pub to: String,
}

/// One local net name change in a channel naming preview. A local channel net has no
/// persistent ID, so it is addressed by its first terminal, which the change keeps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetRename {
    pub terminal: TerminalRef,
    pub from: String,
    pub to: String,
}

/// A previewed change of channel naming scheme: the re-rendered model and only the names it
/// changes. Uses, occurrences, part IDs and the channel order are unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChannelRenames {
    pub records: Instances,
    /// Changed designators in part ID order.
    pub designators: Vec<DesignatorRename>,
    /// Changed local net names in netlist order.
    pub nets: Vec<NetRename>,
}

/// Reserve the next number for `prefix` whose plain designator is unused, as without a scheme.
fn next_free<'a>(numbers: &mut BTreeMap<&'a str, usize>, used: &mut BTreeSet<String>, prefix: &'a str) -> Result<usize, String> {
    let number = numbers.entry(prefix).or_default();
    loop {
        *number += 1;
        if *number > crate::MAX_REFERENCE_NUMBER {
            return Err("Channel reference limit exceeded.".into());
        }
        if used.insert(format!("{prefix}{number}")) {
            return Ok(*number);
        }
    }
}

/// Reserve the next ordinal for `prefix`. A suffixed designator does not show its ordinal, so
/// only the (prefix, number) pair must stay unique; its plain designator text is not reserved.
fn next_ordinal<'a>(numbers: &mut BTreeMap<&'a str, usize>, prefix: &'a str) -> Result<usize, String> {
    let number = numbers.entry(prefix).or_default();
    *number = (*number).checked_add(1).filter(|next| *next <= crate::MAX_REFERENCE_NUMBER).ok_or("Channel reference limit exceeded.")?;
    Ok(*number)
}

/// Number the added uses 2, 3, ... by their lowest part instance ID. Allocation issues IDs in
/// channel order, so the numbering survives reordered rows and save without a stored index.
/// A use without parts has no designators or local nets to name and gets no number.
fn channel_indices(records: &Instances, original: Uuid, first: Uuid) -> BTreeMap<Uuid, usize> {
    let mut lowest = BTreeMap::new();
    for part in records.component_instances.iter().filter(|part| part.circuit_use != original && part.circuit_use != first) {
        let id = lowest.entry(part.circuit_use).or_insert(part.id);
        *id = (*id).min(part.id);
    }
    let mut order: Vec<_> = lowest.into_iter().collect();
    order.sort_by_key(|&(_, id)| id);
    order.into_iter().enumerate().map(|(position, (circuit_use, _))| (circuit_use, position + 2)).collect()
}

/// Refuse a generated designator rather than renumber it silently.
fn collision(reference: &str) -> String {
    format!("Channel designator {reference} already exists; choose another naming scheme or renumber it first.")
}

impl Project {
    /// Instantiate a closed root sheet `count` times (including the original). The returned
    /// model owns its identities: retain it, rather than calling this again for another view.
    /// Resolve it against this drawing with [`Project::instance_netlist`]. A project save still
    /// writes the original single-use project, not this separate expansion of its instances.
    pub fn repeat_sheet(&self, target: SheetTarget, count: usize) -> Result<Instances, String> {
        self.repeat_sheet_named(target, count, None)
    }

    /// Instantiate a closed root sheet as [`Project::repeat_sheet`] does, naming channels 2 and
    /// later with `naming`: designators follow its [`DesignatorScheme`], and every named local
    /// net copy gets the separator and channel label after its name (SIGNAL_B). The original
    /// channel keeps its designators and net names. A generated designator or net name that
    /// collides with an existing one, or exceeds its length limit, is refused, never renumbered;
    /// only [`DesignatorScheme::NextFree`] skips to the next free number. The same project,
    /// count and scheme always give the same names.
    pub fn repeat_sheet_named(&self, target: SheetTarget, count: usize, naming: Option<ChannelNaming>) -> Result<Instances, String> {
        if let Some(naming) = &naming {
            naming.check()?;
        }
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
        for part in self.components.values() {
            records.component_instances.push(ComponentInstance {
                circuit_use: if members.contains(&part.ordinal) { first } else { original },
                definition: part.ordinal,
                id: part.ordinal,
                reference_number: part.reference_number,
                reference: part.reference.clone(),
                overrides: Default::default(),
            });
        }
        let mut channels = Vec::with_capacity(count - 1);
        for _ in 1..count {
            let circuit_use = fresh()?;
            records.circuit_uses.push(CircuitUse { id: circuit_use });
            records.sheet_occurrences.push(SheetOccurrence { id: fresh()?, definition: target.id(), circuit_use, parent: None, parent_slot: None });
            channels.push(circuit_use);
        }
        let mut cursor = self.allocation_high_water();
        let parts = self.channel_designators(&members, &channels, naming.as_ref(), |_, _| {
            cursor = cursor.checked_add(1).filter(|id| *id <= crate::MAX_OBJECT_ID).ok_or("Channel component ID limit exceeded.")?;
            Ok(cursor)
        })?;
        records.component_instances.extend(parts);
        records.sheet_occurrences.sort_by_key(|o| o.id);
        records.channel_naming = naming;
        self.validate_channels(&records)?;
        if records.channel_naming.is_some() {
            // Refuse a generated net name collision now, not when the model is first resolved.
            self.instance_netlist(&records)?;
        }
        Ok(records)
    }

    /// Preview naming an existing expansion with another scheme, or with none. Uses,
    /// occurrences, part IDs and the channel order stay; only the designators and ordinals of
    /// parts in channels 2 and later and the names of local net copies are re-rendered, with the
    /// same collision refusals as [`Project::repeat_sheet_named`]. Per-instance overrides are
    /// kept on their bindings without resolving them, so a stale override does not block
    /// renaming. Nothing is applied: the caller adopts the returned records or discards them.
    pub fn rename_channels(&self, records: &Instances, naming: Option<ChannelNaming>) -> Result<ChannelRenames, String> {
        if let Some(naming) = &naming {
            naming.check()?;
        }
        let (target, channels) = self.validate_channels(records)?;
        let count = records.sheet_occurrences.iter().filter(|o| o.definition == target.id()).count();
        let members = self.channel_members(target, count)?;
        let mut order: Vec<_> = channels.iter().map(|(&circuit_use, &index)| (index, circuit_use)).collect();
        order.sort();
        let order: Vec<_> = order.into_iter().map(|(_, circuit_use)| circuit_use).collect();
        let ids: BTreeMap<_, _> = records.component_instances.iter().map(|part| ((part.circuit_use, part.definition), part.id)).collect();
        let parts = self.channel_designators(&members, &order, naming.as_ref(), |circuit_use, definition| {
            ids.get(&(circuit_use, definition)).copied().ok_or_else(|| "Missing channel binding.".to_owned())
        })?;
        let mut parts: BTreeMap<_, _> = parts.into_iter().map(|part| ((part.circuit_use, part.definition), part)).collect();
        let mut next = records.clone();
        let mut designators = Vec::new();
        for row in &mut next.component_instances {
            if let Some(part) = parts.remove(&(row.circuit_use, row.definition)) {
                if part.reference != row.reference {
                    designators.push(DesignatorRename { id: row.id, from: row.reference.clone(), to: part.reference.clone() });
                }
                row.reference = part.reference;
                row.reference_number = part.reference_number;
            }
        }
        designators.sort_by_key(|rename| rename.id);
        next.channel_naming = naming;
        let before = self.expand_instance_netlist(records, false)?;
        let after = self.expand_instance_netlist(&next, false)?;
        if before.nets.len() != after.nets.len() || before.nets.iter().zip(&after.nets).any(|(old, new)| old.terminals != new.terminals) {
            return Err("Channel renaming changed the net structure.".into());
        }
        let nets = before
            .nets
            .into_iter()
            .zip(after.nets)
            .filter(|(old, new)| old.name != new.name)
            .map(|(old, new)| NetRename { terminal: new.terminals[0].clone(), from: old.name, to: new.name })
            .collect();
        Ok(ChannelRenames { records: next, designators, nets })
    }

    /// Allocate the designators of the added channels, given in channel order (channel 2 first),
    /// for each member part in numeric order; `id` supplies each part's instance ID. Every
    /// existing designator and ordinal of the project stays reserved.
    fn channel_designators(
        &self,
        members: &BTreeSet<u64>,
        channels: &[Uuid],
        naming: Option<&ChannelNaming>,
        mut id: impl FnMut(Uuid, u64) -> Result<u64, String>,
    ) -> Result<Vec<ComponentInstance>, String> {
        let mut used = BTreeSet::new();
        let mut taken = BTreeSet::new();
        let mut numbers = BTreeMap::<&str, usize>::new();
        for part in self.components.values() {
            let prefix = part.definition.reference_prefix();
            used.insert(part.reference.clone());
            taken.insert((prefix, part.reference_number));
            let number = numbers.entry(prefix).or_default();
            *number = (*number).max(part.reference_number);
        }
        let mut parts = Vec::with_capacity(channels.len() * members.len());
        for (position, &circuit_use) in channels.iter().enumerate() {
            let channel = position + 2;
            for &definition in members {
                let source = &self.components[&definition];
                let prefix = source.definition.reference_prefix();
                let (reference_number, reference) = match naming.map(|naming| (naming, naming.designators)) {
                    Some((naming, DesignatorScheme::Suffix)) => {
                        let number = next_ordinal(&mut numbers, prefix)?;
                        let reference = naming.suffixed(&source.reference, channel);
                        crate::schematic::check_reference(&reference).map_err(|error| format!("Channel designator {reference}: {error}."))?;
                        if !used.insert(reference.clone()) {
                            return Err(collision(&reference));
                        }
                        (number, reference)
                    }
                    Some((_, DesignatorScheme::Block { step })) => {
                        let number = step
                            .checked_mul(channel - 1)
                            .and_then(|offset| offset.checked_add(source.reference_number))
                            .filter(|number| *number <= crate::MAX_REFERENCE_NUMBER)
                            .ok_or("Channel reference limit exceeded.")?;
                        let reference = format!("{prefix}{number}");
                        crate::schematic::check_reference(&reference).map_err(|error| format!("Channel designator {reference}: {error}."))?;
                        if !taken.insert((prefix, number)) || !used.insert(reference.clone()) {
                            return Err(collision(&reference));
                        }
                        (number, reference)
                    }
                    _ => {
                        let number = next_free(&mut numbers, &mut used, prefix)?;
                        (number, format!("{prefix}{number}"))
                    }
                };
                parts.push(ComponentInstance {
                    circuit_use,
                    definition,
                    id: id(circuit_use, definition)?,
                    reference_number,
                    reference,
                    overrides: Default::default(),
                });
            }
        }
        Ok(parts)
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
    /// expansion must never fall back to the first occurrence of a definition. Designators of
    /// added parts must equal their naming scheme's rendering. Returns the channel sheet and
    /// the channel index of each added use that has parts.
    pub(super) fn validate_channels(&self, records: &Instances) -> Result<(SheetTarget, BTreeMap<Uuid, usize>), String> {
        let naming = records.channel_naming.as_ref();
        if let Some(naming) = naming {
            naming.check()?;
        }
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
        let channels = channel_indices(records, original, first);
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
            } else {
                let channel = channels[&part.circuit_use];
                let (number, expected) = match naming.map(|naming| (naming, naming.designators)) {
                    Some((naming, DesignatorScheme::Suffix)) => (part.reference_number, naming.suffixed(&source.reference, channel)),
                    Some((_, DesignatorScheme::Block { step })) => (
                        step.checked_mul(channel - 1).and_then(|offset| offset.checked_add(source.reference_number)).unwrap_or(0),
                        format!("{prefix}{}", part.reference_number),
                    ),
                    _ => (part.reference_number, format!("{prefix}{}", part.reference_number)),
                };
                if part.id <= watermark
                    || part.id > crate::MAX_OBJECT_ID
                    || !(1..=crate::MAX_REFERENCE_NUMBER).contains(&part.reference_number)
                    || part.reference_number != number
                    || part.reference != expected
                    || crate::schematic::check_reference(&part.reference).is_err()
                {
                    return Err("Invalid channel component identity or designator.".into());
                }
            }
        }
        if !uses.is_empty() || !required.is_empty() {
            return Err("Unused circuit or missing channel binding.".into());
        }
        Ok((target, channels))
    }

    /// Resolve the expanded model against current definition content. Local nets get separate
    /// terminal groups, not copies of persistent registry IDs. Global labels and power symbols
    /// extend the original group, including any terminals outside the channel. With a naming
    /// scheme, a local copy's display and authored names get the channel suffix; a suffixed
    /// name that already exists or exceeds the net name limit is refused. An unnamed lone
    /// terminal is unconnected in every channel, and a placeholder name is never suffixed.
    pub fn instance_netlist(&self, records: &Instances) -> Result<Netlist, String> {
        self.expand_instance_netlist(records, true)
    }

    /// Expand a channel model into its netlist. When `apply_overrides` is false, skip
    /// per-instance override resolution so structural checks such as [`Project::rename_channels`]
    /// stay independent of stale pinned-part overrides while still validating channel bindings,
    /// connectivity, and generated net names.
    fn expand_instance_netlist(&self, records: &Instances, apply_overrides: bool) -> Result<Netlist, String> {
        if records == &self.sheet_instances() {
            return Ok(self.netlist()?.netlist);
        }
        let (target, channels) = self.validate_channels(records)?;
        let naming = records.channel_naming.as_ref();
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
        let order: BTreeMap<_, _> = records.component_instances.iter().map(|p| (format!("component-{}", p.id), p)).collect();
        let mut names: BTreeSet<String> = match naming {
            Some(_) => result.nets.iter().flat_map(|net| std::iter::once(&net.name).chain(&net.names)).cloned().collect(),
            None => BTreeSet::new(),
        };
        for occurrence in records.sheet_occurrences.iter().filter(|o| o.definition == target.id() && o.id != source.id) {
            let bindings: BTreeMap<_, _> = records
                .component_instances
                .iter()
                .filter(|p| p.circuit_use == occurrence.circuit_use)
                .map(|p| (format!("component-{}", p.definition), p))
                .collect();
            let channel = channels.get(&occurrence.circuit_use).copied();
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
                    let mut local = crate::netlist::Net { id: None, name: net.name.clone(), names: net.names.clone(), terminals };
                    let placeholder = net.names.is_empty() && matches!(net.name.as_str(), "Unconnected" | "Unresolved net");
                    if let (Some(naming), Some(channel), false) = (naming, channel, placeholder) {
                        local.name = naming.suffixed(&net.name, channel);
                        local.names = net.names.iter().map(|name| naming.suffixed(name, channel)).collect();
                        local.names.sort();
                        let fresh: BTreeSet<_> = std::iter::once(&local.name).chain(&local.names).collect();
                        for name in fresh {
                            if name.chars().count() > crate::MAX_NAME {
                                return Err(format!("Channel net name {name} is longer than {} characters.", crate::MAX_NAME));
                            }
                            if !names.insert(name.clone()) {
                                return Err(format!("Channel net name {name} already exists; choose another naming scheme or rename it first."));
                            }
                        }
                    }
                    result.nets.push(local);
                }
            }
        }
        // Keep the native netlist's numeric component and definition-pin order even if a
        // serialized model's uses or component rows were reordered.
        result.components.sort_by_key(|part| order[&part.id].id);
        let mut terminal_order = BTreeMap::new();
        for part in &mut result.components {
            // Apply after expansion so an override on the original cannot leak into a copy.
            let row = order[&part.id];
            if apply_overrides && !row.overrides.is_empty() {
                part.value = self.resolve_instance(row)?.value;
            }
            for (index, pin) in part.terminals.iter().enumerate() {
                terminal_order.insert(TerminalRef { part: part.id.clone(), terminal: pin.terminal.clone() }, (row.id, index));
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
