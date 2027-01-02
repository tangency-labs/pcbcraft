//! Common logical terminal indexing and deterministic net finding order for driver checks.

use super::{
    undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING},
    waivers::{self, Screen},
};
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
#[derive(Clone, Copy)]
pub(super) struct LogicalPin<'a> {
    part: &'a PartInstance,
    pin_number: &'a str,
    definition: &'a PinDefinition,
    pub(super) electrical_type: ElectricalType,
}

impl LogicalPin<'_> {
    /// The ordinal of the component this pin belongs to.
    pub(super) fn component(&self) -> u64 {
        self.part.ordinal
    }

    /// The component pin type for driver checks; none for a power symbol's terminal, which only
    /// names the net.
    pub(super) fn component_type(&self) -> Option<ElectricalType> {
        (self.part.definition.power_terminal() != Some(self.pin_number)).then_some(self.electrical_type)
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
    /// Index logical pins by component and number, and map placed symbols on all sheets to their components.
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

    /// Collect all sheet positions in one traversal, retaining only requested logical pins.
    pub(super) fn locations(&self, project: &Project, wanted: impl IntoIterator<Item = Order>) -> Locations {
        let mut locations: Locations = wanted.into_iter().map(|order| (order, Vec::new())).collect();
        for sheet in project.sheets() {
            let Some(view) = project.for_sheet(sheet.target) else { continue };
            for symbol in view.symbols() {
                for (pin, at) in symbol.unit_definition().pins().iter().zip(symbol.pins()) {
                    let Some(index) = self.index(symbol.component, &pin.number) else { continue };
                    let Some(items) = locations.get_mut(&(symbol.component, index)) else { continue };
                    let appearance = no_connect::Appearance { sheet: sheet.target, symbol: symbol.id(), at };
                    items.push((sheet.target, symbol.ordinal, appearance));
                }
            }
        }
        for items in locations.values_mut() {
            items.sort_by_key(|(sheet, symbol, _)| (sheet.id(), *symbol));
        }
        locations
    }

    /// The logical pin index of one of a part's terminal numbers.
    fn index(&self, component: u64, number: &str) -> Option<usize> {
        self.pins.get(&(component, number)).map(|&(_, index, _)| index)
    }
}

/// Where each of the wanted terminals is drawn, with the sheet and symbol it is ordered by.
pub(super) type Locations = BTreeMap<Order, Vec<(SheetTarget, u64, no_connect::Appearance)>>;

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

/// The first listed pins that `include` takes, and how many it takes in all.
fn select<'a>(pins: &BTreeMap<Order, LogicalPin<'a>>, include: impl Fn(&LogicalPin<'a>) -> bool) -> (usize, Vec<(Order, LogicalPin<'a>)>) {
    let (mut total, mut selected) = (0, Vec::new());
    for (&order, &pin) in pins {
        if include(&pin) {
            total += 1;
            if selected.len() < MAX_PINS_PER_FINDING {
                selected.push((order, pin));
            }
        }
    }
    (total, selected)
}

/// The selected pins as a finding lists them, with every place they are drawn.
fn describe(selected: Vec<(Order, LogicalPin<'_>)>, locations: &Locations) -> Vec<NetPin> {
    selected
        .into_iter()
        .map(|(order, pin)| NetPin {
            target: no_connect::Target { part: pin.part.id(), terminal: pin.pin_number.to_owned() },
            reference: pin.part.reference().to_owned(),
            electrical_type: pin.electrical_type,
            appearances: locations.get(&order).into_iter().flatten().map(|(_, _, appearance)| appearance.clone()).collect(),
        })
        .collect()
}

/// What a waiver of a net's finding depends on: the names of the net, and every pin on it with its
/// type. Part references and the order of pins in a symbol are left out.
fn circuit(rule: &str, names: &[String], pins: &BTreeMap<Order, LogicalPin<'_>>) -> Vec<String> {
    let mut pins: Vec<String> = pins
        .values()
        .map(|pin| {
            let identity = format!("{}/{} {}", pin.part.id(), pin.pin_number, pin.electrical_type.as_str());
            if rule == super::missing_pull::RULE_ID { super::missing_pull::with_pull_spec(identity, pin.definition) } else { identity }
        })
        .collect();
    pins.sort();
    waivers::counted(names, pins)
}

/// Classify once per net, then materialize only the requested terminals. `classify` also says
/// whether the finding is an error. Findings `screen` covers are left out of the list and of both
/// totals, which are the number of findings and the number of errors among them.
pub(super) fn findings<C: Clone, F: Into<waivers::Finding>>(
    project: &Project,
    rule: &str,
    scope: NetScope,
    screen: &mut Screen,
    classify: impl Fn(&BTreeMap<Order, LogicalPin<'_>>) -> Option<(C, bool)>,
    include: impl Fn(&C, &LogicalPin<'_>) -> bool,
    build: impl Fn(C, Net) -> F,
) -> (Vec<F>, usize, usize) {
    let electrical = project.borrowed_electrical_connectivity();
    let wired = match scope {
        NetScope::All => None,
        NetScope::WiredOrNamed => Some(project.wired_nets(electrical)),
    };
    let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);
    let pins = PinIndex::new(project);
    let locate = |wanted: Vec<Order>| pins.locations(project, wanted);
    let (mut total_findings, mut total_errors) = (0, 0);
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
                definition: pin,
                electrical_type: project.effective_pin(part, pin).1,
            });
        }

        let Some((class, error)) = classify(&logical_pins) else { continue };
        let Some((&first_order, first_pin)) = logical_pins.iter().find(|(_, pin)| include(&class, pin)) else { continue };
        let net_id = net_ids.get(index).copied().flatten();
        let key = match net_id {
            Some(id) => format!("{rule}/net/{id}"),
            None => format!("{rule}/{}/{}", first_pin.part.id(), first_pin.pin_number),
        };
        let names = electrical.net_names(index);
        let waived = || -> waivers::Finding {
            let (total, selected) = select(&logical_pins, |pin| include(&class, pin));
            let locations = locate(selected.iter().map(|(order, _)| *order).collect());
            let pins = describe(selected, &locations);
            build(class.clone(), Net { key: key.clone(), id: net_id, name: electrical.net_name(index), names: names.to_vec(), pins, total }).into()
        };
        if screen.covers(&key, None, || circuit(rule, names, &logical_pins), waived) {
            continue;
        }
        total_findings += 1;
        total_errors += usize::from(error);
        // The net index preserves the old stable sort's tie break. Keep only borrowed
        // pin data while a later net can still displace the last candidate.
        let rank = (first_order, key, index);
        if ranked.len() == MAX_FINDINGS {
            if ranked.last_key_value().is_some_and(|(last, _)| last <= &rank) {
                continue;
            }
            ranked.pop_last();
        }
        let (total, selected) = select(&logical_pins, |pin| include(&class, pin));
        ranked.insert(rank, (class, total, selected));
    }

    let locations = locate(ranked.values().flat_map(|(_, _, selected)| selected.iter().map(|(order, _)| *order)).collect());
    let mut findings = Vec::with_capacity(ranked.len());
    for ((_, key, index), (class, total, selected)) in ranked {
        let pins = describe(selected, &locations);
        let id = net_ids.get(index).copied().flatten();
        let net = Net { key, id, name: electrical.net_name(index), names: electrical.net_names(index).to_vec(), pins, total };
        findings.push(build(class, net));
    }
    (findings, total_findings, total_errors)
}
