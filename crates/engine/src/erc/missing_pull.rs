//! Open-collector and open-emitter nets without a pull resistor (`missing_pull`).
//!
//! An `open_collector` or `open_emitter` pin drives its net to one level only; without a pull
//! resistor the net floats at the other. The rule evaluates hierarchy-resolved schematic nets
//! ([`Project::electrical_connectivity`]) and warns once per wired or named net that has one or
//! more such pins and none of the following:
//!
//! - a push-pull driver (`output` or `power_out`), which sets both levels by itself. Contention
//!   between it and the open pins is [`super::multiply_driven`]'s finding. `tri_state` and
//!   `bidirectional` pins can release the net, so they do not exempt it.
//! - a declared supply on the net itself: a power symbol's terminal or a `power_out` pin.
//! - a pull resistor: a two-terminal part whose pins are both effectively `passive` and whose
//!   symbol definition carries positive resistor identity — either an explicit `simulation` binding
//!   with `model: "resistor"` ([`SimulationModel::Resistor`]), or a bundled resistor definition
//!   (`resistor` or `resistor-iec` in `basic-components`, including legacy `starter` saves; an
//!   explicit non-resistor `simulation` binding disqualifies the part) — with one pin on this net
//!   and the other on a net with a declared supply.
//!
//! Supplies are resolved from declared symbol behavior and electrical types, never from net or
//! display names. Pin types carry no rail voltage, so polarity is not checked: a pull to any
//! supply satisfies open-collector and open-emitter nets alike. Non-resistive two-terminal
//! passives (such as capacitors, inductors, diodes, fuses and switches), custom symbols without
//! a `resistor` simulation binding, and multi-terminal passives such as resistor arrays or
//! potentiometers are not recognised as pull resistors and their nets still warn; reference
//! prefixes and display names never qualify a part. Hierarchical interfaces join nets but neither
//! drive nor pull them. Classification uses each logical pin's selected function, or its primary
//! type when unselected. Bare shared contacts without a wire or name stay with `no_connect`.

use super::{
    net_pins::{self, NetScope, Order, PinIndex},
    waivers::{self, Screen},
};
use crate::{
    Project,
    library::{self, SimulationModel},
    no_connect,
    schematic::{ElectricalType, InternalPull, PartInstance, PullResistanceRange, SymbolDefinition},
};
use pcbcraft_units::quantity::Quantity;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub use super::net_pins::NetPin as OpenPin;
pub use super::undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING};

/// Stable machine rule identity for the missing-pull check.
pub const RULE_ID: &str = "missing_pull";
/// Stable machine rule identity for opt-in pull-resistance range warnings.
pub const RANGE_RULE_ID: &str = "pull_resistance_range";

/// Whether a pin electrical type drives only one level and so needs a pull resistor on its net.
pub const fn is_open(electrical_type: ElectricalType) -> bool {
    matches!(electrical_type, ElectricalType::OpenCollector | ElectricalType::OpenEmitter)
}

/// Whether a pin electrical type drives both levels, so its net needs no pull resistor.
pub const fn is_push_pull(electrical_type: ElectricalType) -> bool {
    matches!(electrical_type, ElectricalType::Output | ElectricalType::PowerOut)
}

/// Whether a symbol definition carries positive machine-checked resistor identity.
///
/// An explicit `simulation` binding is authoritative (`SimulationModel::Resistor` accepts and any
/// other model rejects). Without one, require a bundled revision's content, allowing absent legacy
/// attribution. A project can retain a different symbol at the same library address.
/// [`super::undriven_input`] recognises pull and series resistors by it too.
pub(super) fn is_resistor_definition(definition: &SymbolDefinition) -> bool {
    if let Some(binding) = &definition.simulation {
        return binding.model == SimulationModel::Resistor;
    }
    matches!(definition.id.as_str(), "resistor" | "resistor-iec") && library::compatibility::migration::matches_bundled_symbol(definition)
}

/// One missing-pull finding covering a single resolved electrical net.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub net_id: Option<uuid::Uuid>,
    pub net_name: String,
    pub net_names: Vec<String>,
    /// Only the net's open-collector and open-emitter pins, with their sheet positions.
    pub open_pins: Vec<OpenPin>,
    pub total_open_pins: usize,
    pub open_pins_truncated: bool,
}

/// Why a recognised pull resistor failed a pin's declared pull-resistance range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeIssue {
    OutOfRange,
    UnparseableValue,
}

/// One opt-in pull-resistance range warning for a pin declaring `pull_resistance_range` and a
/// recognised pull resistor on its resolved net.
#[derive(Clone, Debug, Serialize)]
pub struct RangeFinding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub issue: RangeIssue,
    pub net_id: Option<uuid::Uuid>,
    pub net_name: String,
    pub net_names: Vec<String>,
    pub pin: no_connect::Target,
    pub pin_reference: String,
    pub resistor: String,
    pub resistor_reference: String,
    pub resistor_value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_ohms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_display: Option<String>,
    pub required_range: PullResistanceRange,
    pub required_display: String,
    pub message: String,
    pub appearances: Vec<no_connect::Appearance>,
}

/// Snapshot-qualified missing-pull report with exact totals and bounded detail lists.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub range_findings: Vec<RangeFinding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// Pull analysis collected in one pass over the project's resolved nets and components.
struct PullAnalysis<'a> {
    anchored: BTreeSet<Order>,
    /// Recognised pull resistors attached to each resolved net index (deduplicated per net).
    pull_resistors: BTreeMap<usize, Vec<&'a PartInstance>>,
}

/// Collect logical pins that hold their net at a supply level on their own (supply nets, pins with
/// an active `internal_pull`, and near pins of recognised pull resistors) plus the recognised pull
/// resistors attached to each net. One pass over the terminals and one over the parts.
fn analyze_pulls<'a>(project: &'a Project) -> PullAnalysis<'a> {
    let electrical = project.borrowed_electrical_connectivity();
    let index = PinIndex::new(project);
    let mut net_of = BTreeMap::new();
    let mut supplied = vec![false; electrical.nets.len()];
    let mut internal_pulled = BTreeSet::new();
    for (net, terminals) in electrical.nets.iter().enumerate() {
        for terminal in terminals {
            let Some((part, pin_index, pin)) = index.logical(terminal) else { continue };
            let order = (part.ordinal, pin_index);
            net_of.insert(order, net);
            let declared = part.definition.power_terminal() == Some(pin.number.as_str());
            supplied[net] |= declared || project.effective_pin(part, pin).1 == ElectricalType::PowerOut;
            if pin.internal_pull.is_some_and(InternalPull::is_active) {
                internal_pulled.insert(order);
            }
        }
    }
    let on_supply = |order: Order| net_of.get(&order).is_some_and(|&net| supplied[net]);
    let mut anchored: BTreeSet<Order> = net_of.keys().copied().filter(|&order| on_supply(order)).collect();
    anchored.extend(internal_pulled);
    let mut pull_resistors: BTreeMap<usize, Vec<&'a PartInstance>> = BTreeMap::new();
    for part in project.components() {
        let [first, second] = part.definition.pins() else { continue };
        if !is_resistor_definition(&part.definition)
            || project.effective_pin(part, first).1 != ElectricalType::Passive
            || project.effective_pin(part, second).1 != ElectricalType::Passive
        {
            continue;
        }
        for (near, far) in [(0, 1), (1, 0)] {
            if on_supply((part.ordinal, far)) {
                anchored.insert((part.ordinal, near));
                if let Some(&net) = net_of.get(&(part.ordinal, near)) {
                    let list = pull_resistors.entry(net).or_default();
                    if !list.iter().any(|existing| existing.ordinal == part.ordinal) {
                        list.push(part);
                    }
                }
            }
        }
    }
    PullAnalysis { anchored, pull_resistors }
}

/// Parse a resistor's authored value text into positive finite ohms.
fn parse_resistance_ohms(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Quantity::Resistance
        .parse(trimmed)
        .or_else(|_| Quantity::Resistance.parse(&format!("{trimmed} Ohm")))
        .ok()?;
    let ohms: f64 = parsed.value().parse().ok()?;
    (ohms.is_finite() && ohms > 0.0).then_some(ohms)
}

/// Format an ohm value with clean engineering units (`Ohm`, `kOhm`, `MOhm`).
fn format_ohms(ohms: f64) -> String {
    let (scaled, unit) = if ohms >= 1_000_000.0 {
        (ohms / 1_000_000.0, "MOhm")
    } else if ohms >= 1_000.0 {
        (ohms / 1_000.0, "kOhm")
    } else {
        (ohms, "Ohm")
    };
    let mut text = format!("{scaled:.6}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    format!("{text} {unit}")
}

/// Format an inclusive pull-resistance range for human-readable warnings.
fn format_range(range: PullResistanceRange) -> String {
    match (range.min_ohms, range.max_ohms) {
        (Some(min), Some(max)) => format!("{} to {}", format_ohms(min as f64), format_ohms(max as f64)),
        (Some(min), None) => format!("at least {}", format_ohms(min as f64)),
        (None, Some(max)) => format!("at most {}", format_ohms(max as f64)),
        (None, None) => "unspecified".into(),
    }
}

/// Evaluate opt-in pull-resistance range checks for every pin declaring `pull_resistance_range`.
fn range_findings(project: &Project, pull_resistors: &BTreeMap<usize, Vec<&PartInstance>>, screen: &mut Screen) -> (Vec<RangeFinding>, usize) {
    if pull_resistors.is_empty() {
        return (Vec::new(), 0);
    }
    let electrical = project.borrowed_electrical_connectivity();
    let wired = project.wired_nets(electrical);
    let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);
    let index = PinIndex::new(project);

    let locate_pin = |component: u64, number: &str| {
        let mut appearances = Vec::new();
        for sheet in project.sheets() {
            let Some(view) = project.for_sheet(sheet.target) else { continue };
            for symbol in view.symbols() {
                if symbol.component != component {
                    continue;
                }
                for (pin, at) in symbol.unit_definition().pins().iter().zip(symbol.pins()) {
                    if pin.number == number {
                        appearances.push((sheet.target.id(), symbol.ordinal, no_connect::Appearance { sheet: sheet.target, symbol: symbol.id(), at }));
                    }
                }
            }
        }
        appearances.sort_by_key(|(sheet, symbol, _)| (*sheet, *symbol));
        appearances.into_iter().map(|(_, _, appearance)| appearance).collect::<Vec<_>>()
    };

    let mut total = 0usize;
    let mut findings = Vec::new();

    for (&net_index, resistors) in pull_resistors {
        if !wired.contains(&net_index) && electrical.net_names(net_index).is_empty() {
            continue;
        }
        let Some(terminals) = electrical.nets.get(net_index) else { continue };
        let mut ranged_pins = BTreeMap::new();
        let mut net_pin_fingerprint = Vec::new();
        for terminal in terminals {
            let Some((part, pin_index, pin)) = index.logical(terminal) else { continue };
            let etype = project.effective_pin(part, pin).1;
            net_pin_fingerprint.push(format!("{}/{} {}", part.id(), pin.number, etype.as_str()));
            if let Some(range) = pin.pull_resistance_range {
                ranged_pins.entry((part.ordinal, pin_index)).or_insert((part, pin, range));
            }
        }
        if ranged_pins.is_empty() {
            continue;
        }
        net_pin_fingerprint.sort();
        net_pin_fingerprint.dedup();
        let names = electrical.net_names(net_index);
        let net_name = electrical.net_name(net_index);
        let net_id = net_ids.get(net_index).copied().flatten();

        for (_, (part, pin, range)) in ranged_pins {
            let required_display = format_range(range);
            for resistor in resistors {
                let measured_ohms = parse_resistance_ohms(resistor.value());
                let issue = match measured_ohms {
                    None => Some(RangeIssue::UnparseableValue),
                    Some(ohms) => {
                        let below = range.min_ohms.is_some_and(|min| ohms < min as f64);
                        let above = range.max_ohms.is_some_and(|max| ohms > max as f64);
                        (below || above).then_some(RangeIssue::OutOfRange)
                    }
                };
                let Some(issue) = issue else { continue };
                let key = match net_id {
                    Some(id) => format!("{RANGE_RULE_ID}/net/{id}/{}/{}/{}", part.id(), pin.number, resistor.id()),
                    None => format!("{RANGE_RULE_ID}/{}/{}/{}", part.id(), pin.number, resistor.id()),
                };
                let measured_display = measured_ohms.map(format_ohms);
                let message = match (&measured_display, issue) {
                    (Some(measured), RangeIssue::OutOfRange) => format!(
                        "{} pin {} on net {} has pull resistor {} ({measured}), outside required range {required_display}",
                        part.reference(),
                        pin.number,
                        net_name,
                        resistor.reference(),
                    ),
                    _ => format!(
                        "{} pin {} on net {} has pull resistor {} with missing or unparseable resistance value {:?} (required {required_display})",
                        part.reference(),
                        pin.number,
                        net_name,
                        resistor.reference(),
                        resistor.value(),
                    ),
                };
                let build_finding = || RangeFinding {
                    key: key.clone(),
                    rule: RANGE_RULE_ID,
                    severity: "warning",
                    issue,
                    net_id,
                    net_name: net_name.clone(),
                    net_names: names.to_vec(),
                    pin: no_connect::Target { part: part.id(), terminal: pin.number.clone() },
                    pin_reference: part.reference().to_owned(),
                    resistor: resistor.id(),
                    resistor_reference: resistor.reference().to_owned(),
                    resistor_value: resistor.value().to_owned(),
                    measured_ohms,
                    measured_display: measured_display.clone(),
                    required_range: range,
                    required_display: required_display.clone(),
                    message: message.clone(),
                    appearances: locate_pin(part.ordinal, &pin.number),
                };
                let circuit = || {
                    let mut parts = net_pin_fingerprint.clone();
                    parts.push(format!("range:{:?}:{:?}", range.min_ohms, range.max_ohms));
                    parts.push(format!("resistor:{}:{}", resistor.id(), resistor.value()));
                    waivers::counted(names, parts)
                };
                if screen.covers(&key, None, circuit, || waivers::Finding::PullResistanceRange(build_finding())) {
                    continue;
                }
                total += 1;
                if findings.len() < MAX_FINDINGS {
                    findings.push(build_finding());
                }
            }
        }
    }

    (findings, total)
}

/// Evaluate the missing-pull rule over hierarchy-resolved connectivity without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let analysis = analyze_pulls(project);
    // Every finding is a warning.
    let (findings, total_missing, _) = net_pins::findings(
        project,
        RULE_ID,
        NetScope::WiredOrNamed,
        screen,
        |pins| {
            let mut open = false;
            for (order, pin) in pins {
                if is_push_pull(pin.electrical_type) || analysis.anchored.contains(order) {
                    return None;
                }
                open |= is_open(pin.electrical_type);
            }
            open.then_some(((), false))
        },
        |(), pin| is_open(pin.electrical_type),
        |(), net| Finding {
            key: net.key,
            rule: RULE_ID,
            severity: "warning",
            net_id: net.id,
            net_name: net.name,
            net_names: net.names,
            open_pins: net.pins,
            total_open_pins: net.total,
            open_pins_truncated: net.total > MAX_PINS_PER_FINDING,
        },
    );
    let (range_findings, total_range) = range_findings(project, &analysis.pull_resistors, screen);
    let total_findings = total_missing + total_range;
    let truncated = total_missing > MAX_FINDINGS || total_range > MAX_FINDINGS;

    Report { project: project.id(), revision, findings, range_findings, total_findings, truncated }
}

impl Project {
    /// Evaluate the missing-pull ERC rule on this snapshot without modifying project state.
    pub fn check_missing_pulls(&self, revision: u64) -> Report {
        check(self, revision)
    }
}

#[cfg(test)]
pub(super) mod tests;
