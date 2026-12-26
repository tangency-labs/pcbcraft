//! Classify physical pins on the cooperative graph. Keep the synchronous rules' logical
//! terminal order and caps, and copy project-sized alias lists only for retained findings.
use super::{Meter, PinId, PinNumber, net_names::NetNamesWork, observe};
use crate::{
    Project,
    erc::{ConflictSeverity, ConflictTable, ConnectionKind, RuleKind, RuleResult, multiply_driven, net_pins::NetPin, undriven_input},
    nets::{Anchor, State},
    no_connect::{PinConnectivity, Target},
    schematic::{ElectricalType, parse_symbol_id},
};
use std::collections::{BTreeMap, BTreeSet};
use undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING, is_driver, is_receiver};
use uuid::Uuid;

type Order = (u64, usize);
type Rank = (Order, String, usize);
struct Candidate {
    id: Option<Uuid>,
    conflict: Option<multiply_driven::Contention>,
    total: usize,
    selected: Vec<(Order, ElectricalType)>,
}

#[derive(Default)]
pub(super) struct Drivers {
    pins: BTreeMap<PinId, (usize, ElectricalType)>,
    prepared: bool,
    inputs: usize,
    drivers: usize,
    logical: BTreeMap<Order, ElectricalType>,
    ids: BTreeMap<Anchor, (usize, Uuid)>,
    wired: BTreeSet<usize>,
    ranked: BTreeMap<Rank, Candidate>,
    aliases: Vec<String>,
    inputs_out: Vec<undriven_input::Finding>,
    drivers_out: Vec<multiply_driven::Finding>,
}

fn pop_detail<T>(items: &mut Vec<T>, names: impl FnOnce(&mut T) -> &mut Vec<String>) -> bool {
    let Some(item) = items.last_mut() else { return false };
    if names(item).pop().is_none() {
        items.pop();
    }
    true
}

pub(super) async fn retire_findings(result: &mut RuleResult, meter: &Meter) {
    loop {
        match result {
            RuleResult::UndrivenInputCheck(report) if !report.findings.is_empty() => {
                meter.visit().await;
                pop_detail(&mut report.findings, |f| &mut f.net_names);
            }
            RuleResult::MultiplyDrivenCheck(report) if !report.findings.is_empty() => {
                meter.visit().await;
                pop_detail(&mut report.findings, |f| &mut f.net_names);
            }
            _ => break,
        }
        observe(());
    }
}

impl Drivers {
    pub(super) fn retire_one(&mut self) -> bool {
        self.pins.pop_first().is_some()
            || self.logical.pop_first().is_some()
            || self.ids.pop_first().is_some()
            || self.wired.pop_first().is_some()
            || self.ranked.pop_first().is_some()
            || self.aliases.pop().is_some()
            || pop_detail(&mut self.inputs_out, |f| &mut f.net_names)
            || pop_detail(&mut self.drivers_out, |f| &mut f.net_names)
    }

    pub(super) fn index(&mut self, component: u64, order: usize, number: &str, kind: ElectricalType) {
        if (is_receiver(kind) || is_driver(kind))
            && let Some(number) = PinNumber::new(number)
        {
            self.inputs += usize::from(is_receiver(kind));
            self.drivers += usize::from(is_driver(kind));
            self.pins.insert((component, number), (order, kind));
        }
    }

    pub(super) fn needs_graph(&self, kind: RuleKind) -> bool {
        match kind {
            RuleKind::UndrivenInput => self.inputs != 0,
            RuleKind::MultiplyDriven => self.drivers >= 2,
            _ => false,
        }
    }

    async fn prepare(&mut self, project: &Project, graph: &NetNamesWork, meter: &Meter) {
        for (i, record) in project.net_registry.records.iter().enumerate() {
            meter.visit().await;
            if matches!(observe(record).state, State::Active {}) {
                self.ids.entry(record.primary.clone()).or_insert((i, record.id));
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for wire in observe(sheet).wires.iter() {
                meter.visit().await;
                for terminal in observe(wire).terminals() {
                    meter.visit().await;
                    if let Some(index) = graph.net_of(crate::WireEndpoint::Terminal(observe(terminal))) {
                        self.wired.insert(index);
                    }
                }
            }
        }
    }

    pub(super) async fn evaluate(
        &mut self,
        project: &Project,
        revision: u64,
        kind: RuleKind,
        index: &PinConnectivity,
        graph: &NetNamesWork,
        meter: &Meter,
    ) -> RuleResult {
        let inputs = matches!(kind, RuleKind::UndrivenInput);
        let rule = if inputs { undriven_input::RULE_ID } else { multiply_driven::RULE_ID };
        let mut total_findings = 0;
        let mut total_errors = 0;
        let table = ConflictTable::defaults();
        if self.needs_graph(kind) {
            if !self.prepared {
                self.prepared = true;
                self.prepare(project, graph, meter).await;
            }
            for (row, terminals) in graph.nets.iter().enumerate() {
                meter.visit().await;
                if inputs && !self.wired.contains(&row) && graph.net_names(row).is_empty() {
                    continue;
                }
                let mut counts = [0usize; ConnectionKind::COUNT];
                for terminal in observe(terminals) {
                    meter.visit().await;
                    let Some((s, i)) = index.location(observe(terminal).symbol) else { continue };
                    let symbol = &project.sheets[s].symbols[i];
                    // A power symbol names the net, not a physical source for contention.
                    // The undriven-input rule still uses the declared electrical type.
                    if !inputs && symbol.definition.power_terminal() == Some(terminal.number()) {
                        continue;
                    }
                    let component = symbol.component;
                    let Some(number) = PinNumber::new(terminal.number()) else { continue };
                    let Some(&(order, ty)) = self.pins.get(&(component, number)) else { continue };
                    if self.logical.insert((component, order), ty).is_none() && is_driver(ty) {
                        counts[ConnectionKind::Pin(ty).index()] += 1;
                    }
                }
                let conflict = if inputs { None } else { multiply_driven::from_counts(&table, &counts) };
                let undriven = inputs && counts.iter().all(|&n| n == 0);
                let mut selected = Vec::new();
                let mut total = 0;
                while !self.logical.is_empty() {
                    meter.visit().await;
                    let Some((order, ty)) = observe(self.logical.pop_first()) else { break };
                    if (undriven && is_receiver(ty)) || conflict.as_ref().is_some_and(|c| c.involved[ConnectionKind::Pin(ty).index()]) {
                        total += 1;
                        if selected.len() < MAX_PINS_PER_FINDING {
                            selected.push((order, ty));
                        }
                    }
                }
                let Some(&(first, _)) = selected.first() else { continue };
                total_findings += 1;
                total_errors += usize::from(conflict.as_ref().is_some_and(|c| c.severity == ConflictSeverity::Error));
                let mut earliest = None;
                for anchor in &graph.networks[row].anchors {
                    meter.visit().await;
                    if let Some(&entry) = self.ids.get(observe(anchor))
                        && earliest.is_none_or(|old| entry < old)
                    {
                        earliest = Some(entry);
                    }
                }
                let id = earliest.map(|(_, id)| id);
                let key = if let Some(id) = id {
                    format!("{rule}/net/{id}")
                } else {
                    let part = &project.components[&first.0];
                    format!("{rule}/{}/{}", part.id(), part.definition.pins()[first.1].number)
                };
                self.ranked.insert((first, key, row), Candidate { id, conflict, total, selected });
                if self.ranked.len() > MAX_FINDINGS {
                    self.ranked.pop_last();
                }
            }
        }
        while !self.ranked.is_empty() {
            meter.visit().await;
            let Some(((_, key, row), candidate)) = observe(self.ranked.pop_first()) else { break };
            let mut pins = Vec::new();
            for ((component, order), electrical_type) in candidate.selected {
                meter.visit().await;
                let part = &project.components[&observe(component)];
                let terminal = part.definition.pins()[order].number.clone();
                let mut appearances = index.appearances(project, component, &terminal);
                appearances.sort_by_key(|a| (a.sheet.id(), parse_symbol_id(&a.symbol)));
                pins.push(NetPin {
                    target: Target { part: part.id(), terminal },
                    reference: part.reference().to_owned(),
                    electrical_type,
                    appearances,
                });
            }
            for name in graph.net_names(row) {
                meter.visit().await;
                self.aliases.push(observe(name).clone());
            }
            let net_names = std::mem::take(&mut self.aliases);
            let net_name = graph.display_names[row].as_deref().unwrap_or("Unconnected").to_owned();
            if let Some(c) = candidate.conflict {
                self.drivers_out.push(multiply_driven::Finding {
                    key,
                    rule,
                    severity: c.severity,
                    net_id: candidate.id,
                    net_name,
                    net_names,
                    conflicting_pairs: c.pairs,
                    drivers: pins,
                    total_drivers: candidate.total,
                    drivers_truncated: candidate.total > MAX_PINS_PER_FINDING,
                });
            } else {
                self.inputs_out.push(undriven_input::Finding {
                    key,
                    rule,
                    severity: "warning",
                    net_id: candidate.id,
                    net_name,
                    net_names,
                    receivers: pins,
                    total_receivers: candidate.total,
                    receivers_truncated: candidate.total > MAX_PINS_PER_FINDING,
                });
            }
        }
        let truncated = total_findings > MAX_FINDINGS;
        if inputs {
            RuleResult::UndrivenInputCheck(undriven_input::Report {
                project: project.id(),
                revision,
                findings: std::mem::take(&mut self.inputs_out),
                total_findings,
                truncated,
            })
        } else {
            RuleResult::MultiplyDrivenCheck(multiply_driven::Report {
                project: project.id(),
                revision,
                findings: std::mem::take(&mut self.drivers_out),
                total_findings,
                total_errors,
                truncated,
            })
        }
    }
}
