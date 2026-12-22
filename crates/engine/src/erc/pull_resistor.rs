//! Pull resistor presence and range electrical rules check (`pull_resistor`).
//!
//! Evaluates hierarchy-resolved schematic nets ([`Project::borrowed_electrical_connectivity`])
//! containing `open_collector` or `open_emitter` pins:
//! - Every wired or named net with an `open_collector` or `open_emitter` pin must have at least
//!   one 2-terminal passive resistor connecting it to a power or reference rail; otherwise a
//!   `missing_pull_resistor` warning is emitted.
//! - Rail nets are resolved strictly from declared electrical types (`power_out`, `power_in`, or
//!   explicit power-symbol terminals) and declared working voltages (`electrical_intent`), never
//!   from net display names.
//! - Each pull resistor's resistance is compared exactly (without floating-point rounding) against
//!   the default pull range of `1 kΩ` to `100 kΩ` inclusive (`MIN_OHMS`..=`MAX_OHMS`). Resistors
//!   outside that range emit a `pull_resistor_out_of_range` warning; resistors without a parseable
//!   resistance value are recorded in `not_checked` rather than passing.

use super::{
    RuleResult,
    net_pins::NetPin,
    voltage_rating::appearances,
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project, SheetTarget,
    library::parts::{FieldType, Quantity, Requirement, Value, decimal, display_quantity},
    nets::intent::Declared,
    no_connect::{self, Appearance},
    schematic::ElectricalType,
};
use serde::Serialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap},
};
use uuid::Uuid;

/// Stable ERC registry identifier for pull resistor presence and range checks.
pub const RULE_ID: &str = "pull_resistor";
/// Finding rule identifier when an open-collector or open-emitter net lacks a pull resistor.
pub const MISSING_PULL_RESISTOR: &str = "missing_pull_resistor";
/// Finding rule identifier when a pull resistor's resistance falls outside `MIN_OHMS`..=`MAX_OHMS`.
pub const PULL_RESISTOR_OUT_OF_RANGE: &str = "pull_resistor_out_of_range";

/// Minimum recommended pull resistance in canonical Ohms (`1 kΩ`).
pub const MIN_OHMS: &str = "1000";
/// Maximum recommended pull resistance in canonical Ohms (`100 kΩ`).
pub const MAX_OHMS: &str = "100000";

/// Maximum detailed findings and `not_checked` entries kept in one report; totals remain exact.
pub const MAX_LISTED: usize = 256;
/// Maximum open-collector/open-emitter pins listed per missing-pull finding.
pub const MAX_PINS_PER_FINDING: usize = 64;

/// Classification of one pull-resistor finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Net has `open_collector` or `open_emitter` pin(s) with no pull resistor to a rail.
    Missing,
    /// Pull resistor value is strictly below [`MIN_OHMS`] (`1 kΩ`).
    TooLow,
    /// Pull resistor value is strictly above [`MAX_OHMS`] (`100 kΩ`).
    TooHigh,
}

/// One unwaived pull-resistor finding with navigable appearances.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    pub net_name: String,
    pub net_names: Vec<String>,
    pub driver_types: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail_net: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resistance_ohms: Option<String>,
    pub min_ohms: &'static str,
    pub max_ohms: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<NetPin>,
    pub total_pins: usize,
    pub pins_truncated: bool,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// One pull resistor whose resistance value could not be verified against the pull range.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    pub part: String,
    pub reference: String,
    pub net_name: String,
    pub rail_net: String,
    pub reason: &'static str,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Per-project pull-resistor ERC results, totals, and bounded detail lists.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_findings: usize,
    pub findings: Vec<Finding>,
    pub total_not_checked: usize,
    pub not_checked: Vec<NotChecked>,
    pub truncated: bool,
}

/// Whether `electrical_type` requires a pull resistor on its net.
pub const fn needs_pull(electrical_type: ElectricalType) -> bool {
    matches!(electrical_type, ElectricalType::OpenCollector | ElectricalType::OpenEmitter)
}

/// Compare two canonical decimal strings without floating-point conversion or rounding.
fn compare_decimal(a: &str, b: &str) -> Ordering {
    let magnitude = |a: &str, b: &str| {
        let (a_whole, a_fraction) = a.split_once('.').unwrap_or((a, ""));
        let (b_whole, b_fraction) = b.split_once('.').unwrap_or((b, ""));
        a_whole.len().cmp(&b_whole.len()).then_with(|| a_whole.cmp(b_whole)).then_with(|| a_fraction.cmp(b_fraction))
    };
    match (a.strip_prefix('-'), b.strip_prefix('-')) {
        (Some(a), Some(b)) => magnitude(b, a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => magnitude(a, b),
    }
}

/// Whether `part` is a 2-terminal passive resistor eligible to serve as a pull resistor.
fn is_resistor(project: &Project, part: &PartInstance) -> bool {
    let pins = part.definition.pins();
    if pins.len() != 2 || !pins.iter().all(|pin| project.effective_pin(part, pin).1 == ElectricalType::Passive) {
        return false;
    }
    if let Some(selection) = &part.part
        && let Some(category) = &selection.resolved.category
    {
        if let Some(primary) = selection.resolved.definition.category.as_ref().and_then(|binding| binding.primary_value.as_deref())
            && let Some(field) = category.fields.get(primary)
        {
            return matches!(field.value_type, FieldType::Quantity { quantity: Quantity::Resistance, .. });
        }
        if let Some(field) = category.fields.get("pcbcraft:resistance")
            && matches!(field.value_type, FieldType::Quantity { quantity: Quantity::Resistance, .. })
        {
            return true;
        }
    }
    (part.definition.library == "basic-components" && matches!(part.definition.id.as_str(), "resistor" | "resistor-iec"))
        || part.definition.reference_prefix() == "R"
}

/// Extract a resistor's canonical resistance in Ohms from its typed part data or visible value.
fn resistance_ohms(part: &PartInstance) -> Option<String> {
    if let Some(selection) = &part.part {
        let field = selection
            .resolved
            .definition
            .category
            .as_ref()
            .and_then(|binding| binding.primary_value.as_deref())
            .filter(|id| {
                selection
                    .resolved
                    .category
                    .as_ref()
                    .and_then(|category| category.fields.get(*id))
                    .is_some_and(|field| matches!(field.value_type, FieldType::Quantity { quantity: Quantity::Resistance, .. }))
            })
            .or_else(|| {
                selection
                    .resolved
                    .category
                    .as_ref()
                    .and_then(|category| category.fields.get("pcbcraft:resistance"))
                    .is_some_and(|field| matches!(field.value_type, FieldType::Quantity { quantity: Quantity::Resistance, .. }))
                    .then_some("pcbcraft:resistance")
            });
        if let Some(field) = field {
            let value = selection
                .manufacturer
                .as_ref()
                .and_then(|manufacturer| manufacturer.specifications.get(field))
                .or_else(|| selection.resolved.definition.fixed_parameters.get(field))
                .or_else(|| match selection.requirements.get(field)? {
                    Requirement::Exact { value } => Some(value),
                    _ => None,
                });
            if let Some(Value::Quantity { value, unit }) = value
                && unit == "Ohm"
                && decimal(value)
            {
                return Some(value.clone());
            }
        }
    }
    Quantity::Resistance.parse(part.value()).ok().map(|quantity| quantity.into_parts().0)
}

#[derive(Clone, Copy)]
struct LogicalPin<'a> {
    part: &'a PartInstance,
    pin_number: &'a str,
    electrical_type: ElectricalType,
}

struct PullCandidate<'a> {
    part: &'a PartInstance,
    rail_net: usize,
    ohms: Option<String>,
}

type Order = (u64, usize);
type Locations = BTreeMap<Order, Vec<(SheetTarget, u64, Appearance)>>;

/// Evaluate pull resistor presence and range on `project` without modifying project state.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// Evaluate pull resistor presence and range as a registry rule result.
pub(super) fn evaluate(project: &Project, revision: u64, screen_state: &mut Screen) -> RuleResult {
    RuleResult::PullResistor(screen(project, revision, screen_state))
}

/// Evaluate pull resistor presence and range, screening findings through `screen`.
fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut report =
        Report { project: project.id(), revision, total_findings: 0, findings: Vec::new(), total_not_checked: 0, not_checked: Vec::new(), truncated: false };

    let has_open_driver = project
        .components()
        .any(|part| part.definition.pins().iter().any(|pin| needs_pull(project.effective_pin(part, pin).1)));
    if !has_open_driver {
        return report;
    }

    let electrical = project.borrowed_electrical_connectivity();
    let wired = project.wired_nets(electrical);
    let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);

    let mut pins_by_key = HashMap::new();
    for part in project.components() {
        for (index, pin) in part.definition.pins().iter().enumerate() {
            pins_by_key.insert((part.ordinal, pin.number.as_str()), (part, index, pin));
        }
    }

    let mut owners = HashMap::new();
    let mut is_rail = vec![false; electrical.nets.len()];
    for symbol in project.all_symbols() {
        owners.insert(symbol.ordinal, symbol.component);
        if let Some(power_pin) = symbol.definition.power_terminal() {
            for terminal in symbol.terminals() {
                if terminal.number() == power_pin
                    && let Some(net_index) = electrical.net_index_for(terminal)
                {
                    is_rail[net_index] = true;
                }
            }
        }
    }

    // Resolve rail nets from declared electrical types and declared working voltages only.
    for (index, terminals) in electrical.nets.iter().enumerate() {
        if !is_rail[index]
            && let Some(net_id) = net_ids.get(index).copied().flatten()
            && matches!(project.declared_voltage(net_id), Declared::Voltage { .. })
        {
            is_rail[index] = true;
        }
        if is_rail[index] {
            continue;
        }
        for terminal in terminals {
            let Some(&component) = owners.get(&terminal.symbol) else { continue };
            let Some(&(part, _, pin)) = pins_by_key.get(&(component, terminal.number())) else { continue };
            if matches!(project.effective_pin(part, pin).1, ElectricalType::PowerOut | ElectricalType::PowerIn) {
                is_rail[index] = true;
                break;
            }
        }
    }

    // Map each net to its 2-terminal passive resistors whose other end connects to a rail net.
    let mut pulls_on_net: HashMap<usize, Vec<PullCandidate<'_>>> = HashMap::new();
    for part in project.components() {
        if !is_resistor(project, part) {
            continue;
        }
        let pins = part.definition.pins();
        let net_of = |number: &str| {
            let mut connected = project.component_terminals(part.ordinal, number).filter_map(|terminal| electrical.net_index_for(terminal));
            let first = connected.next()?;
            if connected.any(|other| other != first) { None } else { Some(first) }
        };
        let (Some(net_a), Some(net_b)) = (net_of(&pins[0].number), net_of(&pins[1].number)) else {
            continue;
        };
        if net_a == net_b {
            continue;
        }
        let ohms = resistance_ohms(part);
        if is_rail[net_b] {
            pulls_on_net.entry(net_a).or_default().push(PullCandidate { part, rail_net: net_b, ohms: ohms.clone() });
        }
        if is_rail[net_a] {
            pulls_on_net.entry(net_b).or_default().push(PullCandidate { part, rail_net: net_a, ohms });
        }
    }

    let locate = |wanted: BTreeSet<Order>| {
        let mut locations: Locations = wanted.into_iter().map(|order| (order, Vec::new())).collect();
        if locations.is_empty() {
            return locations;
        }
        for sheet in project.sheets() {
            let Some(view) = project.for_sheet(sheet.target) else { continue };
            for symbol in view.symbols() {
                for (pin, at) in symbol.unit_definition().pins().iter().zip(symbol.pins()) {
                    let Some(&(_, index, _)) = pins_by_key.get(&(symbol.component, pin.number.as_str())) else { continue };
                    let Some(items) = locations.get_mut(&(symbol.component, index)) else { continue };
                    items.push((sheet.target, symbol.ordinal, Appearance { sheet: sheet.target, symbol: symbol.id(), at }));
                }
            }
        }
        for items in locations.values_mut() {
            items.sort_by_key(|(sheet, symbol, _)| (sheet.id(), *symbol));
        }
        locations
    };

    let mut seen_out_of_range = BTreeSet::new();
    let mut seen_not_checked = BTreeSet::new();

    for (index, terminals) in electrical.nets.iter().enumerate() {
        if !wired.contains(&index) && electrical.net_names(index).is_empty() {
            continue;
        }
        let mut logical_pins: BTreeMap<Order, LogicalPin<'_>> = BTreeMap::new();
        for terminal in terminals {
            let Some(&component) = owners.get(&terminal.symbol) else { continue };
            let Some(&(part, pin_index, pin)) = pins_by_key.get(&(component, terminal.number())) else { continue };
            logical_pins.entry((part.ordinal, pin_index)).or_insert_with(|| LogicalPin {
                part,
                pin_number: &pin.number,
                electrical_type: project.effective_pin(part, pin).1,
            });
        }

        let has_oc = logical_pins.values().any(|pin| pin.electrical_type == ElectricalType::OpenCollector);
        let has_oe = logical_pins.values().any(|pin| pin.electrical_type == ElectricalType::OpenEmitter);
        if !has_oc && !has_oe {
            continue;
        }
        let mut driver_types = Vec::new();
        if has_oc {
            driver_types.push(ElectricalType::OpenCollector.as_str());
        }
        if has_oe {
            driver_types.push(ElectricalType::OpenEmitter.as_str());
        }

        let net_id = net_ids.get(index).copied().flatten();
        let net_name = electrical.net_name(index);
        let net_names = electrical.net_names(index).to_vec();

        let pulls = pulls_on_net.get(&index);
        if pulls.is_none_or(Vec::is_empty) {
            let Some((_, first_pin)) = logical_pins.iter().find(|(_, pin)| needs_pull(pin.electrical_type)) else {
                continue;
            };
            let key = match net_id {
                Some(id) => format!("{MISSING_PULL_RESISTOR}/net/{id}"),
                None => format!("{MISSING_PULL_RESISTOR}/{}/{}", first_pin.part.id(), first_pin.pin_number),
            };
            let circuit = || {
                let mut pins: Vec<String> =
                    logical_pins.values().map(|pin| format!("{}/{} {}", pin.part.id(), pin.pin_number, pin.electrical_type.as_str())).collect();
                pins.sort();
                pins.push("missing".into());
                waivers::counted(&net_names, pins)
            };
            let build = || {
                let mut total_pins = 0usize;
                let mut selected = Vec::new();
                for (&order, &pin) in &logical_pins {
                    if needs_pull(pin.electrical_type) {
                        total_pins += 1;
                        if selected.len() < MAX_PINS_PER_FINDING {
                            selected.push((order, pin));
                        }
                    }
                }
                let locations = locate(selected.iter().map(|(order, _)| *order).collect());
                let mut finding_appearances = Vec::new();
                let pins: Vec<NetPin> = selected
                    .into_iter()
                    .map(|(order, pin)| {
                        let pin_appearances: Vec<Appearance> =
                            locations.get(&order).into_iter().flatten().map(|(_, _, appearance)| appearance.clone()).collect();
                        if let Some(first) = pin_appearances.first() {
                            finding_appearances.push(first.clone());
                        }
                        NetPin {
                            target: no_connect::Target { part: pin.part.id(), terminal: pin.pin_number.to_owned() },
                            reference: pin.part.reference().to_owned(),
                            electrical_type: pin.electrical_type,
                            appearances: pin_appearances,
                        }
                    })
                    .collect();
                Finding {
                    key: key.clone(),
                    rule: MISSING_PULL_RESISTOR,
                    severity: "warning",
                    kind: Kind::Missing,
                    net_id,
                    net_name: net_name.clone(),
                    net_names: net_names.clone(),
                    driver_types: driver_types.clone(),
                    part: None,
                    reference: None,
                    rail_net: None,
                    resistance_ohms: None,
                    min_ohms: MIN_OHMS,
                    max_ohms: MAX_OHMS,
                    pins,
                    total_pins,
                    pins_truncated: total_pins > MAX_PINS_PER_FINDING,
                    message: format!("Net {net_name} has {} pin(s) without a pull resistor to a power rail.", driver_types.join("/")),
                    appearances: finding_appearances,
                }
            };
            if !screen.covers(&key, None, circuit, || waivers::Finding::PullResistor(build())) {
                report.total_findings += 1;
                if report.findings.len() < MAX_LISTED {
                    report.findings.push(build());
                }
            }
            continue;
        }

        for pull in pulls.into_iter().flatten() {
            let rail_name = electrical.net_name(pull.rail_net);
            let reference = pull.part.reference();
            let Some(ohms) = &pull.ohms else {
                if seen_not_checked.insert((pull.part.ordinal, index)) {
                    report.total_not_checked += 1;
                    if report.not_checked.len() < MAX_LISTED {
                        report.not_checked.push(NotChecked {
                            part: pull.part.id(),
                            reference: reference.to_owned(),
                            net_name: net_name.clone(),
                            rail_net: rail_name.clone(),
                            reason: "unknown_resistance",
                            message: format!("{reference} pull resistor on {net_name} not checked: resistance value is unknown"),
                            appearances: appearances(project, pull.part.ordinal),
                        });
                    }
                }
                continue;
            };
            let kind = if compare_decimal(ohms, MIN_OHMS).is_lt() {
                Some(Kind::TooLow)
            } else if compare_decimal(ohms, MAX_OHMS).is_gt() {
                Some(Kind::TooHigh)
            } else {
                None
            };
            let Some(kind) = kind else { continue };
            if !seen_out_of_range.insert(pull.part.ordinal) {
                continue;
            }
            let key = format!("{PULL_RESISTOR_OUT_OF_RANGE}/{}", pull.part.id());
            let circuit = || {
                vec![
                    pull.part.id(),
                    net_name.clone(),
                    rail_name.clone(),
                    ohms.clone(),
                    MIN_OHMS.to_owned(),
                    MAX_OHMS.to_owned(),
                ]
            };
            let build = || {
                let relation = if kind == Kind::TooLow { "below" } else { "above" };
                Finding {
                    key: key.clone(),
                    rule: PULL_RESISTOR_OUT_OF_RANGE,
                    severity: "warning",
                    kind,
                    net_id,
                    net_name: net_name.clone(),
                    net_names: net_names.clone(),
                    driver_types: driver_types.clone(),
                    part: Some(pull.part.id()),
                    reference: Some(reference.to_owned()),
                    rail_net: Some(rail_name.clone()),
                    resistance_ohms: Some(ohms.clone()),
                    min_ohms: MIN_OHMS,
                    max_ohms: MAX_OHMS,
                    pins: Vec::new(),
                    total_pins: 0,
                    pins_truncated: false,
                    message: format!(
                        "{reference} pull resistor on {net_name} ({}) is {relation} the 1 kΩ–100 kΩ range (to {rail_name}).",
                        display_quantity(ohms, "Ohm")
                    ),
                    appearances: appearances(project, pull.part.ordinal),
                }
            };
            if !screen.covers(&key, None, circuit, || waivers::Finding::PullResistor(build())) {
                report.total_findings += 1;
                if report.findings.len() < MAX_LISTED {
                    report.findings.push(build());
                }
            }
        }
    }

    report.truncated = report.findings.len() < report.total_findings || report.not_checked.len() < report.total_not_checked;
    report
}

#[cfg(test)]
mod tests;