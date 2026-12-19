//! Common logical terminal indexing and deterministic net finding order for driver checks.

use crate::{
    Project, SheetTarget, no_connect,
    schematic::{ElectricalType, PartInstance, PinDefinition, Terminal},
};
use serde::Serialize;
use std::collections::BTreeMap;

/// One logical pin, in canonical component and terminal order.
#[derive(Clone, Debug, Serialize)]
pub struct NetPin {
    pub target: no_connect::Target,
    pub reference: String,
    pub electrical_type: ElectricalType,
    pub appearances: Vec<no_connect::Appearance>,
}

/// One deduplicated logical terminal on a resolved net.
pub(super) struct LogicalPin<'a> {
    part: &'a PartInstance,
    pin_number: &'a str,
    pub(super) electrical_type: ElectricalType,
}

impl LogicalPin<'_> {
    pub(super) fn is_supply_symbol(&self) -> bool {
        self.part.definition.power_terminal().is_some()
    }
}

/// A logical pin's canonical position: its part's ordinal and its index in the part definition.
pub(super) type Order = (u64, usize);

/// Each definition and placed pin, indexed once, rather than scanning a large part's entire pin
/// list for every terminal on a high-fan-out net.
pub(super) struct PinIndex<'a> {
    pins: BTreeMap<(u64, &'a str), (&'a PartInstance, usize, &'a PinDefinition)>,
    owners: BTreeMap<u64, u64>,
}

impl<'a> PinIndex<'a> {
    pub(super) fn new(project: &'a Project) -> Self {
        let mut pins = BTreeMap::new();
        for part in project.components() {
            for (index, pin) in part.definition.pins().iter().enumerate() {
                pins.insert((part.ordinal, pin.number.as_str()), (part, index, pin));
            }
        }
        let owners = project.all_symbols().map(|symbol| (symbol.ordinal, symbol.component)).collect();
        Self { pins, owners }
    }

    /// The part, logical pin index and pin definition behind one placed terminal.
    pub(super) fn logical(&self, terminal: &'a Terminal) -> Option<(&'a PartInstance, usize, &'a PinDefinition)> {
        let &component = self.owners.get(&terminal.symbol)?;
        self.pins.get(&(component, terminal.number())).copied()
    }

    /// The logical pin index of one of a part's terminal numbers.
    fn index(&self, component: u64, number: &str) -> Option<usize> {
        self.pins.get(&(component, number)).map(|&(_, index, _)| index)
    }
}

pub(super) struct Net {
    pub key: String,
    pub id: Option<uuid::Uuid>,
    pub name: String,
    pub names: Vec<String>,
    pub pins: Vec<NetPin>,
    pub total: usize,
}

pub(super) enum NetScope {
    All,
    WiredOrNamed,
    /// Wired or named nets, counting physical contacts rather than supply symbols or NC pins.
    ConnectedPins,
}

/// Classify once per net, then materialize only the requested terminals.
pub(super) fn findings<C, F>(
    project: &Project,
    rule: &str,
    scope: NetScope,
    mut classify: impl FnMut(&BTreeMap<Order, LogicalPin<'_>>) -> Option<C>,
    include: impl Fn(&C, ElectricalType) -> bool,
    build: impl Fn(C, Net) -> F,
) -> (Vec<F>, usize) {
    use super::undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING};

    let electrical = project.borrowed_electrical_connectivity();
    let wired = match scope {
        NetScope::All => None,
        NetScope::WiredOrNamed | NetScope::ConnectedPins => Some(project.wired_nets(electrical)),
    };
    let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);
    let pins = PinIndex::new(project);
    let mut total_findings = 0;
    let mut ranked = BTreeMap::new();
    for (index, terminals) in electrical.nets.iter().enumerate() {
        // Shared contacts alone form a net, but no_connect still treats them as unwired.
        if wired.as_ref().is_some_and(|nets| !nets.contains(&index) && electrical.net_names(index).is_empty()) {
            continue;
        }
        let mut logical_pins: BTreeMap<(u64, usize), LogicalPin<'_>> = BTreeMap::new();
        for terminal in terminals {
            let Some((part, pin_index, pin)) = pins.logical(terminal) else { continue };
            logical_pins.entry((part.ordinal, pin_index)).or_insert_with(|| LogicalPin {
                part,
                pin_number: &pin.number,
                electrical_type: project.effective_pin(part, pin).1,
            });
        }

        if matches!(scope, NetScope::ConnectedPins) {
            logical_pins.retain(|_, pin| !pin.is_supply_symbol() && pin.electrical_type != ElectricalType::NoConnect);
        }
        let Some(class) = classify(&logical_pins) else { continue };
        let mut entries = logical_pins.iter().filter(|(_, pin)| include(&class, pin.electrical_type)).peekable();
        let Some(&(&first_order, first_pin)) = entries.peek() else { continue };
        let net_id = net_ids.get(index).copied().flatten();
        let key = match net_id {
            Some(id) => format!("{rule}/net/{id}"),
            None => format!("{rule}/{}/{}", first_pin.part.id(), first_pin.pin_number),
        };
        total_findings += 1;
        // The net index preserves the old stable sort's tie break. Keep only borrowed
        // pin data while a later net can still displace the last candidate.
        let rank = (first_order, key, index);
        if ranked.len() == MAX_FINDINGS {
            if ranked.last_key_value().is_some_and(|(last, _)| last <= &rank) {
                continue;
            }
            ranked.pop_last();
        }
        let total = entries.count();
        let selected =
            logical_pins.into_iter().filter(|(_, pin)| include(&class, pin.electrical_type)).take(MAX_PINS_PER_FINDING).collect::<Vec<_>>();
        ranked.insert(rank, (class, total, selected));
    }

    let mut locations: BTreeMap<Order, Vec<(SheetTarget, u64, no_connect::Appearance)>> = BTreeMap::new();
    for (_, _, selected) in ranked.values() {
        for (order, _) in selected {
            locations.entry(*order).or_default();
        }
    }
    for sheet in project.sheets() {
        let Some(view) = project.for_sheet(sheet.target) else { continue };
        for symbol in view.symbols() {
            for (pin, at) in symbol.unit_definition().pins().iter().zip(symbol.pins()) {
                let Some(index) = pins.index(symbol.component, &pin.number) else { continue };
                let Some(items) = locations.get_mut(&(symbol.component, index)) else { continue };
                let appearance = no_connect::Appearance { sheet: sheet.target, symbol: symbol.id(), at };
                items.push((sheet.target, symbol.ordinal, appearance));
            }
        }
    }
    for items in locations.values_mut() {
        items.sort_by_key(|(sheet, symbol, _)| (sheet.id(), *symbol));
    }

    let mut findings = Vec::with_capacity(ranked.len());
    for ((_, key, index), (class, total, selected)) in ranked {
        let pins = selected
            .into_iter()
            .map(|(order, pin)| NetPin {
                target: no_connect::Target { part: pin.part.id(), terminal: pin.pin_number.to_owned() },
                reference: pin.part.reference().to_owned(),
                electrical_type: pin.electrical_type,
                appearances: locations.get(&order).into_iter().flatten().map(|(_, _, appearance)| appearance.clone()).collect(),
            })
            .collect();
        let id = net_ids.get(index).copied().flatten();
        let net = Net { key, id, name: electrical.net_name(index), names: electrical.net_names(index).to_vec(), pins, total };
        findings.push(build(class, net));
    }
    (findings, total_findings)
}
