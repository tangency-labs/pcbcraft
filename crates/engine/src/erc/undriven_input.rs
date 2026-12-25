//! Undriven-input electrical rules check (`undriven_input`).
//!
//! Evaluates hierarchy-resolved schematic nets ([`Project::electrical_connectivity`]) and reports
//! once per net when one or more `input` pins share a net that has no driving pin (`output`,
//! `bidirectional`, `tri_state`, `open_collector`, `open_emitter`, or `power_out`).
//! Classification uses each logical pin's selected function, or its primary type when unselected.
//!
//! Defaults stay quiet on passive-only and `power_in`-only nets so passive-heavy power designs
//! are not flooded with false positives. Only wired or named nets qualify; bare shared contacts
//! stay with `no_connect`. [`super::multiply_driven`] checks contention separately.

use super::waivers::Screen;
use crate::{Project, schematic::ElectricalType};
use serde::Serialize;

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

pub use super::net_pins::NetPin as ReceiverPin;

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

/// Evaluate the undriven-input rule over hierarchy-resolved connectivity without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    // Every finding is a warning.
    let (findings, total_findings, _) = super::net_pins::findings(
        project,
        RULE_ID,
        super::net_pins::NetScope::WiredOrNamed,
        screen,
        |pins| (!pins.values().any(|pin| is_driver(pin.electrical_type))).then_some(((), false)),
        |(), pin| is_receiver(pin.electrical_type),
        |(), net| Finding {
            key: net.key,
            rule: RULE_ID,
            severity: "warning",
            net_id: net.id,
            net_name: net.name,
            net_names: net.names,
            receivers: net.pins,
            total_receivers: net.total,
            receivers_truncated: net.total > MAX_PINS_PER_FINDING,
        },
    );
    let truncated = total_findings > MAX_FINDINGS;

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
