//! Connection counts on wired or named nets. A loose pin belongs to the no-connect
//! check; a wire stub or an isolated label is a connection worth checking here.

use super::{
    net_pins::{self, NetScope},
    waivers::Screen,
};
use crate::{Project, schematic::ElectricalType};
use serde::Serialize;

pub use super::net_pins::NetPin;

/// A single physical contact, or (in strict mode) two or more passive contacts.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub net_id: Option<uuid::Uuid>,
    pub net_name: String,
    pub net_names: Vec<String>,
    pub pins: Vec<NetPin>,
    pub total_pins: usize,
    pub pins_truncated: bool,
}

/// Exact totals with the same detail limits as the driver rules.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub enabled: bool,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

pub(super) enum Check {
    Single,
    Passive { strict: bool },
}

impl Check {
    pub(super) fn run(self, project: &Project, revision: u64, screen: &mut Screen) -> Report {
        let (rule, enabled, scope) = match self {
            Self::Single => (super::SINGLE_PIN_NET.id, true, NetScope::ConnectedPins),
            Self::Passive { strict } => (super::PASSIVE_ONLY_NET.id, strict, NetScope::WiredOrNamed),
        };
        let mut report = Report { project: project.id(), revision, enabled, findings: Vec::new(), total_findings: 0, truncated: false };
        if !enabled {
            return report;
        }
        let (findings, total, _) = net_pins::findings(
            project,
            rule,
            scope,
            screen,
            |pins| match self {
                Self::Single => (pins.len() == 1).then_some(((), false)),
                Self::Passive { .. } => (pins.len() >= 2
                    && pins.values().all(|pin| !pin.is_supply_symbol() && pin.electrical_type == ElectricalType::Passive))
                .then_some(((), false)),
            },
            |_, _| true,
            |(), net| Finding {
                key: net.key,
                rule,
                severity: "warning",
                net_id: net.id,
                net_name: net.name,
                net_names: net.names,
                total_pins: net.total,
                pins_truncated: net.total > net.pins.len(),
                pins: net.pins,
            },
        );
        report.truncated = total > findings.len() || findings.iter().any(|finding| finding.pins_truncated);
        report.findings = findings;
        report.total_findings = total;
        report
    }
}
