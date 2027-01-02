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
//! - a terminal with a declared internal pull-up or pull-down.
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
//!
//! Independently, pins may specify an inclusive expected resistance range. Only those pins check
//! the values of the recognised external pulls. An internal pull does not supply a measured value.

mod range;
use super::{
    net_pins::{self, NetScope, Order, PinIndex},
    waivers::Screen,
};
use crate::{
    Project,
    library::{self, SimulationModel},
    schematic::{ElectricalType, InternalPull, PartInstance, PinDefinition, SymbolDefinition},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub use super::net_pins::NetPin as OpenPin;
pub use super::undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING};
pub use range::{RANGE_RULE_ID, RangeFinding, RangeIssue};

/// Stable machine rule identity for the missing-pull check.
pub const RULE_ID: &str = "missing_pull";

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

/// Keep historical waiver fingerprints byte-identical on pins with no pull metadata.
pub(super) fn with_pull_spec(mut identity: String, pin: &PinDefinition) -> String {
    if let Some(pull) = pin.internal_pull {
        identity.push_str(&format!(" pull:{}", pull.as_str()));
    }
    if let Some(range) = pin.pull_resistance_range {
        identity.push_str(&format!(" range:{:?}:{:?}", range.min_ohms, range.max_ohms));
    }
    identity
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

/// Snapshot-qualified report. The two warning lists share the rule's detail limit.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub range_findings: Vec<RangeFinding>,
    pub total_findings: usize,
    pub truncated: bool,
}

struct PullAnalysis<'a> {
    anchored: BTreeSet<Order>,
    /// Only nets with at least one expected range need resistor values and supply-net indices.
    external: BTreeMap<usize, Vec<(&'a PartInstance, usize)>>,
}

/// Index terminal membership and supply declarations first, then examine each part once. A
/// declared internal pull holds its own net but cannot turn it into a supply for another net.
/// A resistor between supplies is a load, not an external pull on either net.
fn analyze_pulls<'a>(project: &'a Project, index: &PinIndex<'a>) -> PullAnalysis<'a> {
    let electrical = project.borrowed_electrical_connectivity();
    let mut net_of = BTreeMap::new();
    let mut supplied = vec![false; electrical.nets.len()];
    let mut ranged = vec![false; electrical.nets.len()];
    let mut anchored = BTreeSet::new();
    for (net, terminals) in electrical.nets.iter().enumerate() {
        for terminal in terminals {
            let Some((part, pin_index, pin)) = index.logical(terminal) else { continue };
            let order = (part.ordinal, pin_index);
            net_of.insert(order, net);
            let declared = part.definition.power_terminal() == Some(pin.number.as_str());
            supplied[net] |= declared || project.effective_pin(part, pin).1 == ElectricalType::PowerOut;
            ranged[net] |= pin.pull_resistance_range.is_some();
            if pin.internal_pull.is_some_and(InternalPull::is_active) {
                anchored.insert(order);
            }
        }
    }
    anchored.extend(net_of.iter().filter_map(|(&order, &net)| supplied[net].then_some(order)));
    let mut external = BTreeMap::<_, Vec<_>>::new();
    for part in project.components() {
        let [first, second] = part.definition.pins() else { continue };
        if !is_resistor_definition(&part.definition)
            || project.effective_pin(part, first).1 != ElectricalType::Passive
            || project.effective_pin(part, second).1 != ElectricalType::Passive
        {
            continue;
        }
        for (near, far) in [(0, 1), (1, 0)] {
            let Some(&supply) = net_of.get(&(part.ordinal, far)) else { continue };
            if supplied[supply] {
                let order = (part.ordinal, near);
                anchored.insert(order);
                if let Some(&net) = net_of.get(&order)
                    && ranged[net]
                    && !supplied[net]
                {
                    external.entry(net).or_default().push((part, supply));
                }
            }
        }
    }
    PullAnalysis { anchored, external }
}

/// Evaluate the missing-pull rule over hierarchy-resolved connectivity without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let index = PinIndex::new(project);
    let analysis = analyze_pulls(project, &index);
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
    let (range_findings, total_range) = range::findings(project, &index, analysis.external, screen, MAX_FINDINGS - findings.len());
    let total_findings = total_missing + total_range;
    let truncated = total_findings > MAX_FINDINGS;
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
