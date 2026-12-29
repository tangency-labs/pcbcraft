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

/// Exclude supply declarations and NC pins from the count and detail, not the waiver fingerprint.
fn is_contact(pin: &net_pins::LogicalPin<'_>) -> bool {
    pin.component_type().is_some_and(|kind| kind != ElectricalType::NoConnect)
}

impl Check {
    /// Evaluate `single_pin_net` or opt-in strict `passive_only_net` over wired or named nets.
    /// Returns an empty disabled report when `Passive { strict: false }` is requested. Excludes
    /// power-symbol supply terminals and `no_connect` pins from counted contacts and detail lists
    /// (while keeping them in waiver fingerprints) and filters matched findings through `screen`.
    pub(super) fn run(self, project: &Project, revision: u64, screen: &mut Screen) -> Report {
        let (rule, enabled) = match self {
            Self::Single => (super::SINGLE_PIN_NET.id, true),
            Self::Passive { strict } => (super::PASSIVE_ONLY_NET.id, strict),
        };
        let mut report = Report { project: project.id(), revision, enabled, findings: Vec::new(), total_findings: 0, truncated: false };
        if !enabled {
            return report;
        }
        let (findings, total, _) = net_pins::findings(
            project,
            rule,
            NetScope::WiredOrNamed,
            screen,
            |pins| match self {
                Self::Single => (pins.values().filter(|pin| is_contact(pin)).take(2).count() == 1).then_some(((), false)),
                Self::Passive { .. } => {
                    let passive = pins.len() >= 2 && pins.values().all(|pin| pin.component_type() == Some(ElectricalType::Passive));
                    passive.then_some(((), false))
                }
            },
            |(), pin| is_contact(pin),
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
