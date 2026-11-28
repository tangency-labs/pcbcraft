//! Undriven-input electrical rules check (`undriven_input`).
//!
//! Evaluates hierarchy-resolved schematic nets ([`Project::electrical_connectivity`]) and reports
//! once per net when one or more `input` pins share a net that has no driving pin (`output`,
//! `bidirectional`, `tri_state`, `open_collector`, `open_emitter`, or `power_out`).
//! Classification uses each logical pin's selected function, or its primary type when unselected.
//!
//! Defaults stay quiet on passive-only and `power_in`-only nets so passive-heavy power designs
//! are not flooded with false positives. Unwired pins remain reported by the `no_connect` rule
//! rather than duplicated here. Multiple-driver contention, open-collector pull-up heuristics,
//! single-pin net checks and strict passive-only mode remain separate rules.

use crate::{
    Project, SheetTarget, no_connect,
    schematic::{ElectricalType, PartInstance, SymbolPlacement},
};
use serde::Serialize;
use std::collections::BTreeMap;

/// Stable machine rule identity for the undriven-input check.
pub const RULE_ID: &str = "undriven_input";
/// Maximum number of detailed findings kept in one report; totals remain exact.
pub const MAX_FINDINGS: usize = 256;
/// Maximum number of receiving pins listed per finding, bounding report size on large nets.
pub const MAX_PINS_PER_FINDING: usize = 64;

/// Whether a pin electrical type can drive a net's input pins.
pub const fn is_driver(electrical_type: ElectricalType) -> bool {
    matches!(
        electrical_type,
        ElectricalType::Output
            | ElectricalType::Bidirectional
            | ElectricalType::TriState
            | ElectricalType::OpenCollector
            | ElectricalType::OpenEmitter
            | ElectricalType::PowerOut
    )
}

/// Whether a pin electrical type requires a driving source on its net under this rule.
pub const fn is_receiver(electrical_type: ElectricalType) -> bool {
    matches!(electrical_type, ElectricalType::Input)
}

/// One receiving pin on an undriven net, in canonical component and terminal order.
#[derive(Clone, Debug, Serialize)]
pub struct ReceiverPin {
    pub target: no_connect::Target,
    pub reference: String,
    pub electrical_type: ElectricalType,
    pub appearances: Vec<no_connect::Appearance>,
}

/// One undriven-input finding covering a single resolved electrical net.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub net_id: Option<uuid::Uuid>,
    pub net_name: String,
    pub net_names: Vec<String>,
    pub receivers: Vec<ReceiverPin>,
    pub total_receivers: usize,
    pub receivers_truncated: bool,
}

/// Snapshot-qualified undriven-input report with exact totals and bounded detail lists.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// One deduplicated logical terminal on a resolved net.
struct LogicalPin<'a> {
    part: &'a PartInstance,
    pin_number: &'a str,
    electrical_type: ElectricalType,
}

/// Evaluate the undriven-input rule over hierarchy-resolved connectivity without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    let electrical = project.electrical_connectivity();
    let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);
    let components: BTreeMap<u64, &PartInstance> = project.components().map(|part| (part.ordinal, part)).collect();
    let mut locations: BTreeMap<u64, (SheetTarget, SymbolPlacement)> = BTreeMap::new();
    for sheet in project.sheets() {
        let Some(view) = project.for_sheet(sheet.target) else { continue };
        for symbol in view.symbols() {
            locations.insert(symbol.ordinal, (sheet.target, symbol.clone()));
        }
    }

    let appearances_for = |component: u64, pin_number: &str| -> Vec<no_connect::Appearance> {
        let mut items: Vec<_> = project
            .component_terminals(component, pin_number)
            .filter_map(|terminal| {
                let (sheet, symbol) = locations.get(&terminal.symbol)?;
                let pin_index = symbol.unit_definition().pin_index(pin_number)?;
                let at = *symbol.pins().get(pin_index)?;
                Some(((sheet.id(), symbol.ordinal), no_connect::Appearance { sheet: *sheet, symbol: symbol.id(), at }))
            })
            .collect();
        items.sort_by_key(|(order, _)| *order);
        items.into_iter().map(|(_, appearance)| appearance).collect()
    };

    let mut ranked: Vec<((u64, usize), Finding)> = Vec::new();
    for (index, terminals) in electrical.nets.iter().enumerate() {
        let mut logical_pins: BTreeMap<(u64, usize), LogicalPin<'_>> = BTreeMap::new();
        for terminal in terminals {
            let Some((_, symbol)) = locations.get(&terminal.symbol) else { continue };
            let Some(&part) = components.get(&symbol.component) else { continue };
            let Some(pin_index) = part.definition.pin_index(terminal.number()) else { continue };
            let Some(pin) = part.definition.pins().get(pin_index) else { continue };
            logical_pins.entry((part.ordinal, pin_index)).or_insert_with(|| LogicalPin {
                part,
                pin_number: &pin.number,
                electrical_type: project.effective_pin(part, pin).1,
            });
        }

        if logical_pins.values().any(|pin| is_driver(pin.electrical_type)) {
            continue;
        }

        let receiver_entries: Vec<((u64, usize), &LogicalPin<'_>)> =
            logical_pins.iter().filter(|(_, pin)| is_receiver(pin.electrical_type)).map(|(&order, pin)| (order, pin)).collect();
        let Some(&(first_order, first_pin)) = receiver_entries.first() else {
            continue;
        };

        let net_id = net_ids.get(index).copied().flatten();
        let key = match net_id {
            Some(id) => format!("{RULE_ID}/net/{id}"),
            None => format!("{RULE_ID}/{}/{}", first_pin.part.id(), first_pin.pin_number),
        };
        let total_receivers = receiver_entries.len();
        let receivers_truncated = total_receivers > MAX_PINS_PER_FINDING;
        let receivers = receiver_entries
            .into_iter()
            .take(MAX_PINS_PER_FINDING)
            .map(|(_, pin)| ReceiverPin {
                target: no_connect::Target { part: pin.part.id(), terminal: pin.pin_number.to_owned() },
                reference: pin.part.reference().to_owned(),
                electrical_type: pin.electrical_type,
                appearances: appearances_for(pin.part.ordinal, pin.pin_number),
            })
            .collect();

        ranked.push((
            first_order,
            Finding {
                key,
                rule: RULE_ID,
                severity: "warning",
                net_id,
                net_name: electrical.net_name(index),
                net_names: electrical.net_names(index).to_vec(),
                receivers,
                total_receivers,
                receivers_truncated,
            },
        ));
    }

    ranked.sort_by(|(order_a, finding_a), (order_b, finding_b)| order_a.cmp(order_b).then_with(|| finding_a.key.cmp(&finding_b.key)));
    let total_findings = ranked.len();
    let truncated = total_findings > MAX_FINDINGS;
    let findings = ranked.into_iter().take(MAX_FINDINGS).map(|(_, finding)| finding).collect();

    Report { project: project.id(), revision, findings, total_findings, truncated }
}

impl Project {
    /// Evaluate the undriven-input ERC rule on this snapshot without modifying project state.
    pub fn check_undriven_inputs(&self, revision: u64) -> Report {
        check(self, revision)
    }
}

#[cfg(test)]
mod tests;
