//! Opt-in checks of external pull values. Count violations using sorted values rather than
//! comparing every pin with every resistor, even when the detail list is full.

use super::{Order, PartInstance, PinIndex, Project, Screen, net_pins::Locations, with_pull_spec};
use crate::{
    erc::waivers,
    no_connect,
    schematic::{PinDefinition, PullResistanceRange},
};
use pcbcraft_units::quantity::{Quantity, display_quantity};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Stable machine identity for the range warnings within `missing_pull`.
pub const RANGE_RULE_ID: &str = "pull_resistance_range";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeIssue {
    OutOfRange,
    UnparseableValue,
}

/// One opt-in warning for a logical pin and a recognised external pull on its resolved net.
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
    /// Exact decimal in base units, absent when the authored value cannot be parsed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_ohms: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_display: Option<String>,
    pub required_range: PullResistanceRange,
    pub required_display: String,
    pub message: String,
    pub appearances: Vec<no_connect::Appearance>,
}

fn ohms(value: &str) -> String {
    display_quantity(value, "Ohm").replace('Ω', "Ohm")
}

fn format_range(range: PullResistanceRange) -> String {
    let show = |n: u64| ohms(&n.to_string());
    match (range.min_ohms, range.max_ohms) {
        (Some(min), Some(max)) => format!("{} to {}", show(min), show(max)),
        (Some(min), None) => format!("at least {}", show(min)),
        (None, Some(max)) => format!("at most {}", show(max)),
        (None, None) => "unspecified".into(), // Rejected by the library reader.
    }
}

struct Pull<'a> {
    part: &'a PartInstance,
    supply: usize,
    value: Option<String>,
    // Canonical resistance is non-negative with at most 36 digits. For comparisons to integral
    // bounds only the whole part and the existence of a nonzero fraction matter. None sorts first.
    rank: Option<(u128, bool)>,
}

impl<'a> Pull<'a> {
    fn new((part, supply): (&'a PartInstance, usize)) -> Self {
        let value = Quantity::Resistance.parse(part.value()).ok().map(|quantity| quantity.into_parts().0);
        let rank = value.as_deref().and_then(|text| {
            let (whole, fractional) = text.split_once('.').map_or((text, false), |(whole, _)| (whole, true));
            Some((whole.parse().ok()?, fractional))
        });
        Self { part, supply, value, rank }
    }
}

/// The two disjoint slices `..low` and `high..` include unreadable values and outliers.
fn outside(pulls: &[Pull<'_>], range: PullResistanceRange) -> (usize, usize) {
    let min = (u128::from(range.min_ohms.unwrap_or(0)), false);
    let low = pulls.partition_point(|pull| pull.rank < Some(min));
    let high = range.max_ohms.map_or(pulls.len(), |max| pulls.partition_point(|pull| pull.rank <= Some((u128::from(max), false))));
    (low, high)
}

struct Requirement<'a> {
    part: &'a PartInstance,
    pin: &'a PinDefinition,
    range: PullResistanceRange,
}

struct Net<'a> {
    id: Option<uuid::Uuid>,
    name: String,
    names: &'a [String],
    locations: &'a Locations,
}

impl Net<'_> {
    fn describe(&self, key: &str, order: Order, requirement: &Requirement<'_>, pull: &Pull<'_>) -> RangeFinding {
        let required_display = format_range(requirement.range);
        let measured_display = pull.value.as_deref().map(ohms);
        let resistor = pull.part;
        let part = requirement.part;
        let number = &requirement.pin.number;
        let subject = format!("{} pin {number} on net {} has pull resistor {}", part.reference(), self.name, resistor.reference());
        let (issue, message) = match &measured_display {
            Some(measured) => (RangeIssue::OutOfRange, format!("{subject} ({measured}), outside required range {required_display}")),
            None => (
                RangeIssue::UnparseableValue,
                format!("{subject} with missing or unparseable resistance value {:?} (required {required_display})", resistor.value()),
            ),
        };
        RangeFinding {
            key: key.to_owned(),
            rule: RANGE_RULE_ID,
            severity: "warning",
            issue,
            net_id: self.id,
            net_name: self.name.clone(),
            net_names: self.names.to_vec(),
            pin: no_connect::Target { part: part.id(), terminal: number.clone() },
            pin_reference: part.reference().to_owned(),
            resistor: resistor.id(),
            resistor_reference: resistor.reference().to_owned(),
            resistor_value: resistor.value().to_owned(),
            measured_ohms: pull.value.clone(),
            measured_display,
            required_range: requirement.range,
            required_display,
            message,
            appearances: self.locations.get(&order).into_iter().flatten().map(|(_, _, appearance)| appearance.clone()).collect(),
        }
    }
}

/// Include the signal and supply connections, not their display references or sheet positions.
fn circuit<'a>(project: &'a Project, index: &PinIndex<'a>, net: usize) -> Vec<String> {
    let graph = project.borrowed_electrical_connectivity();
    let mut pins = Vec::new();
    for terminal in &graph.nets[net] {
        let Some((part, _, pin)) = index.logical(terminal) else { continue };
        let identity = format!("{}/{} {}", part.id(), pin.number, project.effective_pin(part, pin).1.as_str());
        pins.push(with_pull_spec(identity, pin));
    }
    pins.sort();
    pins.dedup();
    waivers::counted(graph.net_names(net), pins)
}

pub(super) fn findings<'a>(
    project: &'a Project,
    index: &PinIndex<'a>,
    external: BTreeMap<usize, Vec<(&'a PartInstance, usize)>>,
    screen: &mut Screen,
    limit: usize,
) -> (Vec<RangeFinding>, usize) {
    if external.is_empty() {
        return (Vec::new(), 0);
    }
    let graph = project.borrowed_electrical_connectivity();
    let wired = project.wired_nets(graph);
    let ids = project.persistent_net_ids().unwrap_or_default();
    let mut requirements = BTreeMap::<_, BTreeMap<_, _>>::new();
    for &net in external.keys() {
        if !wired.contains(&net) && graph.net_names(net).is_empty() {
            continue;
        }
        for terminal in &graph.nets[net] {
            let Some((part, i, pin)) = index.logical(terminal) else { continue };
            if let Some(range) = pin.pull_resistance_range {
                requirements.entry(net).or_default().insert((part.ordinal, i), Requirement { part, pin, range });
            }
        }
    }
    let locations = index.locations(project, requirements.values().flat_map(|pins| pins.keys().copied()));
    // Index the few keys that still require a fingerprint even after the result list fills.
    let mut watched = BTreeMap::<_, Vec<_>>::new();
    for key in screen.watched_keys().filter(|key| key.starts_with(RANGE_RULE_ID)) {
        if let Some((prefix, resistor)) = key.rsplit_once('/') {
            watched.entry(prefix.to_owned()).or_default().push(resistor.to_owned());
        }
    }
    let mut total = 0;
    let mut rows = Vec::new();
    for (net, parts) in external {
        let Some(pins) = requirements.get(&net) else { continue };
        let info = Net { id: ids.get(net).copied().flatten(), name: graph.net_name(net), names: graph.net_names(net), locations: &locations };
        let mut pulls: Vec<_> = parts.into_iter().map(Pull::new).collect();
        pulls.sort_by_key(|pull| (pull.rank, pull.part.ordinal));
        let positions: BTreeMap<_, _> = pulls.iter().enumerate().map(|(i, pull)| (pull.part.id(), i)).collect();
        for (&order, requirement) in pins {
            let (low, high) = outside(&pulls, requirement.range);
            let count = low + (pulls.len() - high);
            total += count;
            if count == 0 || (rows.len() == limit && watched.is_empty()) {
                continue;
            }
            let pin = format!("{}/{}", requirement.part.id(), requirement.pin.number);
            let prefix = match info.id {
                Some(id) => format!("{RANGE_RULE_ID}/net/{id}/{pin}"),
                None => format!("{RANGE_RULE_ID}/{pin}"),
            };
            let watch = watched.remove(&prefix).unwrap_or_default();
            // Reserve one replacement per possible waiver. Also consider named rows beyond that prefix.
            let mut selected: BTreeSet<_> = (0..low).chain(high..pulls.len()).take(limit - rows.len() + watch.len()).collect();
            selected.extend(watch.iter().filter_map(|id| positions.get(id).copied()).filter(|&i| i < low || i >= high));
            for i in selected {
                let pull = &pulls[i];
                let key = format!("{prefix}/{}", pull.part.id());
                let describe = || info.describe(&key, order, requirement, pull);
                let fingerprint = || {
                    let mut parts = waivers::counted(&circuit(project, index, net), circuit(project, index, pull.supply));
                    parts.push(pull.part.value().to_owned());
                    parts
                };
                if screen.covers(&key, None, fingerprint, || waivers::Finding::PullResistanceRange(describe())) {
                    total -= 1;
                } else if rows.len() < limit {
                    rows.push(describe());
                }
            }
        }
    }
    (rows, total)
}
