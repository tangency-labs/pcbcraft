//! Hierarchy sheet pin and child label pairing ERC rule.
//!
//! Checks that every parent sheet pin has a matching hierarchical label on its child sheet and
//! every hierarchical label has a matching sheet pin on a parent sheet symbol. Matching is by
//! exact case-sensitive interface name on the child sheet. This rule does not evaluate direction
//! compatibility across the boundary.
//!
//! Each finding includes the child sheet and its path (`Parent/Child/...`). A label on a
//! sheet with no parent placement has no `parent` field in the report. Finding keys are
//! independent of report ordering, and the check does not modify the project.

use crate::{Project, SheetTarget, hierarchy::Direction, schematic::Point, sheets::SchematicSheet};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// A parent sheet pin has no matching hierarchical label on its child sheet.
pub const UNMATCHED_SHEET_PIN: &str = "unmatched_sheet_pin";
/// A hierarchical label has no matching sheet pin on a parent sheet symbol.
pub const UNMATCHED_HIERARCHICAL_LABEL: &str = "unmatched_hierarchical_label";

const MAX_FINDINGS: usize = 256;

/// One sheet referenced by a hierarchy pairing finding, with its hierarchical path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SheetRef {
    pub sheet: SheetTarget,
    pub name: String,
    pub path: String,
}

/// The parent sheet-symbol side of a pairing finding, when a parent placement exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ParentSide {
    pub sheet: Arc<SheetRef>,
    pub sheet_symbol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    pub at: Point,
}

/// The child sheet side of a pairing finding, naming the child path and optional label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChildSide {
    pub sheet: Arc<SheetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Point>,
}

/// Navigable schematic position for a hierarchy pairing finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub at: Point,
}

/// A pairing error identifying the child sheet and, if present, the parent placement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub name: String,
    pub direction: Direction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentSide>,
    pub child: ChildSide,
    pub appearance: Appearance,
}

/// Snapshot-qualified hierarchy pairing results, capped at 256 detailed entries with exact totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// Parent-side sheet pin extracted for pairing evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetPinEntry {
    pub parent: Arc<SheetRef>,
    pub sheet_symbol: String,
    pub pin_id: u64,
    pub name: String,
    pub direction: Direction,
    pub at: Point,
    pub child: Arc<SheetRef>,
}

/// Child-side hierarchical label extracted for pairing evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildLabelEntry {
    pub child: Arc<SheetRef>,
    pub label_id: u64,
    pub name: String,
    pub direction: Direction,
    pub at: Point,
    pub parent: Option<(Arc<SheetRef>, String, Point)>,
}

/// Build one shared reference per sheet, guarding against cycles in its display path.
fn sheet_refs(
    project: Uuid,
    sheets: &BTreeMap<Uuid, &SchematicSheet>,
    parents: &BTreeMap<Uuid, (Uuid, u64, Point)>,
) -> BTreeMap<Uuid, Arc<SheetRef>> {
    let mut refs = BTreeMap::new();
    for (&sheet_id, own) in sheets {
        let mut segments = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = sheet_id;
        while seen.insert(cursor) {
            if let Some(sheet) = sheets.get(&cursor) {
                segments.push(sheet.sheet_name.as_str());
            }
            let Some(&(parent_id, _, _)) = parents.get(&cursor) else {
                break;
            };
            cursor = parent_id;
        }
        segments.reverse();
        let sheet = SheetTarget { project, sheet: sheet_id };
        refs.insert(sheet_id, Arc::new(SheetRef { sheet, name: own.sheet_name.clone(), path: segments.join("/") }));
    }
    refs
}

/// Extract all parent sheet pins and child hierarchical labels from a project snapshot.
pub fn extract_interfaces(project: &Project) -> (Vec<SheetPinEntry>, Vec<ChildLabelEntry>) {
    extract_from_sheets(project.id(), project.sheets.iter())
}

/// Extract parent sheet pins and child hierarchical labels in two passes over `sheets`.
///
/// The first pass indexes every sheet by UUID and records the first parent sheet-symbol placement
/// for each referenced child so shared hierarchical paths can be built up front. The second pass
/// derives parent-side pins for each sheet symbol from its resolved child's labels via
/// `pins_for_labels`, skipping symbols whose child sheet is missing from the snapshot, and records
/// every sheet's hierarchical labels with its optional parent placement. This determines the exact
/// pin and label sets handed to `check_interfaces` (dangling subsheet references emit no pins,
/// while labels on unparented sheets still reach evaluation with `parent: None`).
fn extract_from_sheets<'a>(project: Uuid, sheets: impl Iterator<Item = &'a SchematicSheet> + Clone) -> (Vec<SheetPinEntry>, Vec<ChildLabelEntry>) {
    let mut by_id = BTreeMap::new();
    let mut parents: BTreeMap<Uuid, (Uuid, u64, Point)> = BTreeMap::new();

    for own in sheets.clone() {
        by_id.insert(own.sheet_id, own);
        for block in own.subsheets.iter() {
            parents.entry(block.child).or_insert((own.sheet_id, block.id, block.at));
        }
    }

    let refs = sheet_refs(project, &by_id, &parents);

    let mut pins = Vec::new();
    let mut labels = Vec::new();

    for own in sheets {
        let own_ref = &refs[&own.sheet_id];
        for block in own.subsheets.iter() {
            let Some(child) = by_id.get(&block.child) else {
                continue;
            };
            let child_ref = &refs[&child.sheet_id];
            let sheet_symbol = format!("sheet-symbol-{}", block.id);
            for pin in block.pins_for_labels(&child.labels) {
                pins.push(SheetPinEntry {
                    parent: own_ref.clone(),
                    sheet_symbol: sheet_symbol.clone(),
                    pin_id: pin.label.id,
                    name: pin.label.name.clone(),
                    direction: pin.label.direction,
                    at: pin.at,
                    child: child_ref.clone(),
                });
            }
        }

        let parent_info =
            parents.get(&own.sheet_id).map(|&(parent_id, block_id, at)| (refs[&parent_id].clone(), format!("sheet-symbol-{block_id}"), at));

        for label in own.labels.iter() {
            labels.push(ChildLabelEntry {
                child: own_ref.clone(),
                label_id: label.id,
                name: label.name.clone(),
                direction: label.direction,
                at: label.at,
                parent: parent_info.clone(),
            });
        }
    }

    (pins, labels)
}

/// Evaluate sheet pin / child label pairing over extracted interface records.
///
/// Pairing matches by `(child sheet UUID, exact case-sensitive interface name)` without
/// comparing pin and label directions.
pub fn check_interfaces(project_id: Uuid, revision: u64, pins: &[SheetPinEntry], labels: &[ChildLabelEntry]) -> Report {
    let label_keys: BTreeSet<(Uuid, &str)> = labels.iter().map(|label| (label.child.sheet.id(), label.name.as_str())).collect();
    let pin_keys: BTreeSet<(Uuid, &str)> = pins.iter().map(|pin| (pin.child.sheet.id(), pin.name.as_str())).collect();

    let mut all_findings = Vec::new();

    for pin in pins {
        if !label_keys.contains(&(pin.child.sheet.id(), pin.name.as_str())) {
            let key = format!("{UNMATCHED_SHEET_PIN}/{}/{}/{}", pin.parent.sheet.id(), pin.sheet_symbol, pin.name);
            all_findings.push(Finding {
                key,
                rule: UNMATCHED_SHEET_PIN,
                severity: "error",
                name: pin.name.clone(),
                direction: pin.direction,
                parent: Some(ParentSide {
                    sheet: pin.parent.clone(),
                    sheet_symbol: pin.sheet_symbol.clone(),
                    pin: Some(format!("label-{}", pin.pin_id)),
                    at: pin.at,
                }),
                child: ChildSide { sheet: pin.child.clone(), label: None, at: None },
                appearance: Appearance { sheet: pin.parent.sheet, at: pin.at },
            });
        }
    }

    for label in labels {
        if !pin_keys.contains(&(label.child.sheet.id(), label.name.as_str())) {
            let key = format!("{UNMATCHED_HIERARCHICAL_LABEL}/{}/label-{}", label.child.sheet.id(), label.label_id);
            let parent = label.parent.as_ref().map(|(sheet, sheet_symbol, at)| ParentSide {
                sheet: sheet.clone(),
                sheet_symbol: sheet_symbol.clone(),
                pin: None,
                at: *at,
            });
            all_findings.push(Finding {
                key,
                rule: UNMATCHED_HIERARCHICAL_LABEL,
                severity: "error",
                name: label.name.clone(),
                direction: label.direction,
                parent,
                child: ChildSide { sheet: label.child.clone(), label: Some(format!("label-{}", label.label_id)), at: Some(label.at) },
                appearance: Appearance { sheet: label.child.sheet, at: label.at },
            });
        }
    }

    all_findings.sort_by(|a, b| {
        let rank = |rule: &str| u8::from(rule != UNMATCHED_SHEET_PIN);
        rank(a.rule).cmp(&rank(b.rule)).then_with(|| a.key.cmp(&b.key))
    });

    let total_findings = all_findings.len();
    let truncated = total_findings > MAX_FINDINGS;
    all_findings.truncate(MAX_FINDINGS);

    Report { project: project_id, revision, findings: all_findings, total_findings, truncated }
}

/// Evaluate sheet pin / child label pairing on `project` at `revision`. Read-only.
pub fn check(project: &Project, revision: u64) -> Report {
    let (pins, labels) = extract_interfaces(project);
    check_interfaces(project.id(), revision, &pins, &labels)
}

#[cfg(test)]
mod tests;
