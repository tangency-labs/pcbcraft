//! Unwired sheet pin ERC rule (`unwired_sheet_pin`).
//!
//! A sheet pin shows a child sheet's hierarchical label on the parent sheet. This rule warns for
//! each sheet pin that nothing is attached to on its parent sheet: no wire ends on it and no net
//! label or power symbol sits on it. The signal then stops at the sheet outline, even when its
//! label is wired inside the child sheet, which no per-net rule can see when only passive parts
//! are on it.
//!
//! Attachment is read from the parent sheet's own connectivity, so it follows the contact rules
//! of the netlist. A pin with a wire on it is attached, also when that wire leads nowhere: the
//! no-connect rule reports the open wire end, and a no-connect marker there records the intent.
//! Sheets without a parent placement have no sheet pins; their labels stay with
//! [`super::hierarchy_pairing`], so no label is reported by both rules.
//!
//! Each finding addresses the pin on the parent sheet. Keys depend only on the parent sheet, the
//! sheet symbol and the label, and the check does not modify the project.

use super::waivers::{self, Screen};
use crate::{
    Project, SheetTarget,
    hierarchy::Direction,
    schematic::{Point, WireEndpoint},
};
use serde::Serialize;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Stable machine rule identity for the unwired sheet pin check.
pub const RULE_ID: &str = "unwired_sheet_pin";
/// Maximum number of detailed findings kept in one report; totals remain exact.
pub const MAX_FINDINGS: usize = 256;

/// A warning for one sheet pin with nothing attached on its parent sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// The pin's name, which is the name of its hierarchical label in the child sheet.
    pub name: String,
    pub direction: Direction,
    /// The parent sheet the pin is drawn on.
    pub sheet: SheetTarget,
    /// The sheet symbol that carries the pin, as `sheet-symbol-N`.
    pub sheet_symbol: String,
    /// The pin's own identity, as `label-N`: the ID wire commands take as `sheet_pin`.
    pub label: String,
    /// The child sheet the pin leads into.
    pub child: SheetTarget,
    pub child_name: String,
    /// The pin's connection point on the parent sheet.
    pub at: Point,
}

/// Snapshot-qualified unwired sheet pin results, capped at 256 detailed entries with exact totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// Report every sheet pin with nothing attached on its parent sheet. Read-only.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers. Only sheets that place a child
/// sheet build their local connectivity.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut findings = Vec::new();
    for own in project.sheets.iter().filter(|own| !own.subsheets.is_empty()) {
        let sheet = SheetTarget { project: project.id(), sheet: own.sheet_id };
        let Some(view) = project.for_sheet(sheet) else { continue };
        let local = view.sheet_local_named_connectivity();
        let attached: BTreeSet<u64> = (0..local.nets.len())
            .flat_map(|net| local.endpoints(net))
            .filter_map(|endpoint| match endpoint {
                WireEndpoint::SheetPin(id) => Some(id),
                _ => None,
            })
            .collect();
        for block in view.sheet_symbols() {
            for pin in view.sheet_pins(block).filter(|pin| !attached.contains(&pin.label.id)) {
                let (sheet_symbol, label) = (format!("sheet-symbol-{}", block.id), format!("label-{}", pin.label.id));
                findings.push(Finding {
                    key: format!("{RULE_ID}/{}/{sheet_symbol}/{label}", own.sheet_id),
                    rule: RULE_ID,
                    severity: "warning",
                    name: pin.label.name.clone(),
                    direction: pin.label.direction,
                    sheet,
                    sheet_symbol,
                    label,
                    child: SheetTarget { project: project.id(), sheet: block.child },
                    child_name: view.child_name(block).to_owned(),
                    at: pin.at,
                });
            }
        }
    }

    findings.sort_by(|a, b| a.key.cmp(&b.key));
    findings.retain(|finding| {
        let circuit = || vec![finding.name.clone(), serde_json::json!(finding.direction).to_string()];
        !screen.covers(&finding.key, None, circuit, || waivers::Finding::UnwiredSheetPin(finding.clone()))
    });
    let total_findings = findings.len();
    let truncated = total_findings > MAX_FINDINGS;
    findings.truncate(MAX_FINDINGS);

    Report { project: project.id(), revision, findings, total_findings, truncated }
}

#[cfg(test)]
mod tests;
