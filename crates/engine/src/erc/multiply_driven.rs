//! Driver contention on resolved nets. Compare type counts, not pairs of physical pins.

use super::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind, net_pins, undriven_input::is_driver, waivers::Screen};
use crate::{Project, schematic::ElectricalType};
use serde::Serialize;

pub use super::net_pins::NetPin as DriverPin;
pub use super::undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING};

pub const RULE_ID: &str = "multiply_driven";

/// One finding per net, at the highest severity of its conflicting driver pairs.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: ConflictSeverity,
    pub net_id: Option<uuid::Uuid>,
    pub net_name: String,
    pub net_names: Vec<String>,
    pub conflicting_pairs: Vec<String>,
    pub drivers: Vec<DriverPin>,
    pub total_drivers: usize,
    pub drivers_truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub total_errors: usize,
    pub truncated: bool,
}

#[derive(Clone)]
pub(super) struct Contention {
    pub(super) severity: ConflictSeverity,
    pub(super) pairs: Vec<String>,
    pub(super) involved: [bool; ConnectionKind::COUNT],
}

fn contention(table: &ConflictTable, pins: impl Iterator<Item = ElectricalType>) -> Option<Contention> {
    let mut counts = [0usize; ConnectionKind::COUNT];
    for kind in pins.filter(|&kind| is_driver(kind)) {
        counts[ConnectionKind::Pin(kind).index()] += 1;
    }
    from_counts(table, &counts)
}

pub(super) fn from_counts(table: &ConflictTable, counts: &[usize; ConnectionKind::COUNT]) -> Option<Contention> {
    let mut conflict = Contention { severity: ConflictSeverity::Ok, pairs: Vec::new(), involved: [false; ConnectionKind::COUNT] };
    for (a, &count) in counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        for (b, &other) in counts.iter().enumerate().skip(a) {
            if other == 0 || (a == b && count < 2) {
                continue;
            }
            let (left, right) = (ConnectionKind::ALL[a], ConnectionKind::ALL[b]);
            let severity = table.get(left, right);
            if severity != ConflictSeverity::Ok {
                conflict.severity = conflict.severity.max(severity);
                conflict.pairs.push(ConflictPair::new(left, right).key());
                conflict.involved[a] = true;
                conflict.involved[b] = true;
            }
        }
    }
    (!conflict.pairs.is_empty()).then_some(conflict)
}

/// Count only physical drivers involved in a non-OK table cell. Interfaces join nets but do not drive them.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let table = ConflictTable::defaults();
    let (findings, total_findings, total_errors) = net_pins::findings(
        project,
        RULE_ID,
        net_pins::NetScope::All,
        screen,
        |pins| {
            let conflict = contention(&table, pins.values().filter_map(net_pins::LogicalPin::component_type))?;
            let error = conflict.severity == ConflictSeverity::Error;
            Some((conflict, error))
        },
        |conflict, pin| pin.component_type().is_some_and(|kind| conflict.involved[ConnectionKind::Pin(kind).index()]),
        |conflict, net| Finding {
            key: net.key,
            rule: RULE_ID,
            severity: conflict.severity,
            net_id: net.id,
            net_name: net.name,
            net_names: net.names,
            conflicting_pairs: conflict.pairs,
            drivers: net.pins,
            total_drivers: net.total,
            drivers_truncated: net.total > MAX_PINS_PER_FINDING,
        },
    );
    Report { project: project.id(), revision, findings, total_findings, total_errors, truncated: total_findings > MAX_FINDINGS }
}
