//! Unmatched hierarchical label ERC rule.
//!
//! Reports hierarchical labels on sheets that have no parent sheet-symbol placement. Parent sheet
//! pins are currently derived directly from the placed child sheet's labels, so independent
//! parent-pin mismatch checks are intentionally omitted until sheet pins have independent data.
//!
//! Each finding identifies the unparented sheet and label with a navigable position. Finding keys
//! are deterministic and independent of iteration order, and the check does not modify the project.

use super::waivers::{self, Screen};
use crate::{Project, SheetTarget, hierarchy::Direction, schematic::Point};
use serde::Serialize;
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// A hierarchical label on a sheet with no parent sheet-symbol placement.
pub const UNMATCHED_HIERARCHICAL_LABEL: &str = "unmatched_hierarchical_label";

pub(super) const MAX_FINDINGS: usize = 256;

/// One sheet referenced by an unmatched-label finding, with its display path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SheetRef {
    pub sheet: SheetTarget,
    pub name: String,
    pub path: String,
}

/// The sheet and hierarchical label side of an unmatched-label finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChildSide {
    pub sheet: Arc<SheetRef>,
    pub label: String,
    pub at: Point,
}

/// Navigable schematic position for an unmatched-label finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub at: Point,
}

/// An error reporting a hierarchical label on a sheet with no parent placement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub name: String,
    pub direction: Direction,
    pub child: ChildSide,
    pub appearance: Appearance,
}

/// Snapshot-qualified unmatched hierarchical label results, capped at 256 detailed entries with exact totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// Report hierarchical labels on sheets without a parent sheet-symbol placement. Read-only.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let parented: BTreeSet<Uuid> = project.sheets.iter().flat_map(|sheet| sheet.subsheets.iter().map(|block| block.child)).collect();

    let mut all_findings = Vec::new();
    for own in project.sheets.iter() {
        if own.labels.is_empty() || parented.contains(&own.sheet_id) {
            continue;
        }
        let sheet = SheetTarget { project: project.id(), sheet: own.sheet_id };
        let sheet_ref = Arc::new(SheetRef { sheet, name: own.sheet_name.clone(), path: own.sheet_name.clone() });
        for label in own.labels.iter() {
            let label_id = format!("label-{}", label.id);
            let key = format!("{UNMATCHED_HIERARCHICAL_LABEL}/{}/{label_id}", own.sheet_id);
            all_findings.push(Finding {
                key,
                rule: UNMATCHED_HIERARCHICAL_LABEL,
                severity: "error",
                name: label.name.clone(),
                direction: label.direction,
                child: ChildSide { sheet: Arc::clone(&sheet_ref), label: label_id, at: label.at },
                appearance: Appearance { sheet, at: label.at },
            });
        }
    }

    all_findings.sort_by(|a, b| a.key.cmp(&b.key));
    all_findings.retain(|finding| {
        let circuit = || vec![finding.name.clone(), serde_json::json!(finding.direction).to_string()];
        !screen.covers(&finding.key, None, circuit, || waivers::Finding::HierarchyPairing(finding.clone()))
    });
    let total_findings = all_findings.len();
    let truncated = total_findings > MAX_FINDINGS;
    all_findings.truncate(MAX_FINDINGS);

    Report { project: project.id(), revision, findings: all_findings, total_findings, truncated }
}

#[cfg(test)]
mod tests;
