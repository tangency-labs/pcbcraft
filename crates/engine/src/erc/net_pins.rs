//! Common logical terminal indexing and deterministic net finding order for driver checks.

use crate::{
    Project, SheetTarget, no_connect,
    schematic::{ElectricalType, PartInstance},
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

type Order = (u64, usize);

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
}

/// Classify once per net, then materialize only the requested terminals.
pub(super) fn findings<C, F>(
    project: &Project,
    rule: &str,
    limit: usize,
    scope: NetScope,
    classify: impl Fn(&BTreeMap<Order, LogicalPin<'_>>) -> Option<C>,
    include: impl Fn(&C, ElectricalType) -> bool,
    build: impl Fn(C, Net) -> F,
) -> Vec<F> {
    let electrical = project.borrowed_electrical_connectivity();
    let wired = match scope {
        NetScope::All => None,
        NetScope::WiredOrNamed => Some(project.wired_nets(electrical)),
    };
    let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);
    // Index each definition and placed pin once, rather than scanning a large part's
    // entire pin list for every terminal on a high-fan-out net.
    let mut pins = BTreeMap::new();
    for part in project.components() {
        for (index, pin) in part.definition.pins().iter().enumerate() {
            pins.insert((part.ordinal, pin.number.as_str()), (part, index, pin));
        }
    }
    let mut owners = BTreeMap::new();
    let mut locations: BTreeMap<_, Vec<(SheetTarget, u64, no_connect::Appearance)>> = BTreeMap::new();
    for sheet in project.sheets() {
        let Some(view) = project.for_sheet(sheet.target) else { continue };
        for symbol in view.symbols() {
            owners.insert(symbol.ordinal, symbol.component);
            for (pin, at) in symbol.unit_definition().pins().iter().zip(symbol.pins()) {
                let Some(&(_, index, _)) = pins.get(&(symbol.component, pin.number.as_str())) else { continue };
                let appearance = no_connect::Appearance { sheet: sheet.target, symbol: symbol.id(), at };
                locations.entry((symbol.component, index)).or_default().push((sheet.target, symbol.ordinal, appearance));
            }
        }
    }

    for items in locations.values_mut() {
        items.sort_by_key(|(sheet, symbol, _)| (sheet.id(), *symbol));
    }

    let mut ranked: Vec<(Order, String, F)> = Vec::new();
    for (index, terminals) in electrical.nets.iter().enumerate() {
        // Shared contacts alone form a net, but no_connect still treats them as unwired.
        if wired.as_ref().is_some_and(|nets| !nets.contains(&index) && electrical.net_names(index).is_empty()) {
            continue;
        }
        let mut logical_pins: BTreeMap<(u64, usize), LogicalPin<'_>> = BTreeMap::new();
        for terminal in terminals {
            let Some(&component) = owners.get(&terminal.symbol) else { continue };
            let Some(&(part, pin_index, pin)) = pins.get(&(component, terminal.number())) else { continue };
            logical_pins.entry((part.ordinal, pin_index)).or_insert_with(|| LogicalPin {
                part,
                pin_number: &pin.number,
                electrical_type: project.effective_pin(part, pin).1,
            });
        }

        let Some(class) = classify(&logical_pins) else { continue };
        let mut entries = logical_pins.iter().filter(|(_, pin)| include(&class, pin.electrical_type)).peekable();
        let Some(&(&first_order, first_pin)) = entries.peek() else { continue };
        let net_id = net_ids.get(index).copied().flatten();
        let key = match net_id {
            Some(id) => format!("{rule}/net/{id}"),
            None => format!("{rule}/{}/{}", first_pin.part.id(), first_pin.pin_number),
        };
        let total = entries.clone().count();
        let pins = entries
            .take(limit)
            .map(|(&order, pin)| NetPin {
                target: no_connect::Target { part: pin.part.id(), terminal: pin.pin_number.to_owned() },
                reference: pin.part.reference().to_owned(),
                electrical_type: pin.electrical_type,
                appearances: locations.get(&order).into_iter().flatten().map(|(_, _, appearance)| appearance.clone()).collect(),
            })
            .collect();
        let net = Net { key: key.clone(), id: net_id, name: electrical.net_name(index), names: electrical.net_names(index).to_vec(), pins, total };
        ranked.push((first_order, key, build(class, net)));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, _, finding)| finding).collect()
}
