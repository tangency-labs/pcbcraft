//! Project-wide spelling conflicts, independent of whether the labels are wired together.
//! Compare the same resolved names as connectivity, without changing the nets they name.

use super::Severities;
use super::waivers::{self, Screen};
use crate::{
    Project, SheetTarget,
    schematic::{Point, WireEndpoint, symbol_id},
};
use serde::Serialize;
use std::collections::BTreeMap;

/// Distinct names equal after Unicode lowercasing.
pub const CASE_ONLY: &str = "case_only_names";
/// The same spelling on a local and a global label.
pub const LOCAL_GLOBAL: &str = "local_global_same_name";
/// A global label with no other global label or power symbol of the same resolved spelling.
pub const LONE_GLOBAL: &str = "lone_global_label";

const MAX_FINDINGS: usize = 256;
const MAX_NAMES: usize = 64;
const MAX_PLACEMENTS: usize = 16;

/// The source of a resolved name, in report order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Local,
    Global,
    Power,
}

/// One drawing of an authored name, with its electrical anchor.
#[derive(Clone, Debug, Serialize)]
pub struct Placement {
    pub source: Source,
    pub sheet: SheetTarget,
    pub object: String,
    pub at: Point,
}

/// One spelling and the placements that use it.
#[derive(Clone, Debug, Serialize)]
pub struct NameUse {
    pub name: String,
    pub placements: Vec<Placement>,
    pub total_placements: usize,
}

/// One label-name finding: a conflict between names, or a lone global label.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub names: Vec<NameUse>,
    pub total_names: usize,
}

/// The label-name rules' results, in key order.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// Includes errors omitted by the finding cap.
    pub total_errors: usize,
    /// Whether any list (findings, names or placements) omits entries its total counts.
    pub truncated: bool,
}

/// Each placement belongs to one exact spelling. Bus labels are not electrical contacts;
/// hierarchical labels and sheet pins are interfaces, not names of the net.
fn authored_names(project: &Project) -> BTreeMap<String, Vec<Placement>> {
    let mut by_name = BTreeMap::<String, Vec<Placement>>::new();
    let mut view = project.clone();
    for (index, info) in project.sheets().enumerate() {
        view.sheet_index = index;
        for (end, name, at, global) in view.wire_markers() {
            let (source, object) = match end {
                WireEndpoint::Terminal(pin) => (Source::Power, symbol_id(pin.symbol)),
                WireEndpoint::NetLabel(id) => (if global { Source::Global } else { Source::Local }, format!("net-label-{id}")),
                _ => continue,
            };
            let name = view.resolved_net_name(name).into_owned();
            by_name.entry(name).or_default().push(Placement { source, sheet: info.target, object, at });
        }
    }
    by_name
}

/// Keep even long escaped names addressable by the waiver command. A literal slash cannot
/// occur inside a token, so the compact form cannot collide with a short spelling.
fn finding_key(rule: &str, name: &str) -> String {
    let key = format!("{rule}/{}", crate::nets::display::token(name));
    if key.len() <= waivers::MAX_KEY_LEN { key } else { format!("{rule}/long/{}", waivers::fingerprint(&[name.to_owned()])) }
}

type Spelling<'a> = (&'a str, &'a [Placement]);

/// Fingerprint all participants, including those beyond the detail limits, but not their positions.
fn circuit(spellings: &[Spelling<'_>]) -> Vec<String> {
    let mut parts = Vec::new();
    for &(name, placements) in spellings {
        for at in placements {
            parts.push(format!("{:?}/{}/{}/{name}", at.source, at.sheet.id(), at.object));
        }
    }
    parts.sort();
    parts
}

/// Build details only for retained or waived findings.
fn detail(key: String, rule: &'static str, severity: &'static str, spellings: &[Spelling<'_>]) -> Finding {
    let mut names = Vec::new();
    for &(name, all) in spellings.iter().take(MAX_NAMES) {
        let placements = all.iter().take(MAX_PLACEMENTS).cloned().collect();
        names.push(NameUse { name: name.into(), placements, total_placements: all.len() });
    }
    Finding { key, rule, severity, names, total_names: spellings.len() }
}

/// Group exact spellings once, and use byte-ordered spelling groups for all label-name rules.
/// Local/global comparisons omit power symbols, even if they use the same spelling. A lone global
/// label is reported when `severities.lone_global_label` is not ignore and no other global label
/// or power symbol uses the same resolved spelling.
pub(super) fn evaluate(project: &Project, severities: &Severities, screen: &mut Screen) -> Report {
    let mut by_name = authored_names(project);
    let mut folded = BTreeMap::<String, Vec<Spelling<'_>>>::new();
    let mut kept = BTreeMap::new();
    let mut total_findings = 0;
    let mut total_errors = 0;
    let mut consider = |rule, severity: &'static str, name: &str, spellings: Vec<_>| {
        let key = finding_key(rule, name);
        if screen.covers(&key, None, || circuit(&spellings), || waivers::Finding::LabelNames(detail(key.clone(), rule, severity, &spellings))) {
            return;
        }
        total_findings += 1;
        total_errors += usize::from(severity == "error");
        kept.insert(key, (rule, severity, spellings));
        if kept.len() > MAX_FINDINGS {
            kept.pop_last();
        }
    };
    for (name, placements) in &mut by_name {
        // Group the three sources so Local, Global and Power each form a contiguous slice.
        placements.sort_unstable_by(|a, b| {
            (a.source, a.sheet.id(), a.at.y_nm, a.at.x_nm, &a.object).cmp(&(b.source, b.sheet.id(), b.at.y_nm, b.at.x_nm, &b.object))
        });
        let labels = &placements[..placements.partition_point(|at| at.source != Source::Power)];
        if labels.first().is_some_and(|at| at.source == Source::Local) && labels.last().is_some_and(|at| at.source == Source::Global) {
            consider(LOCAL_GLOBAL, "warning", name, vec![(name.as_str(), labels)]);
        }
        let global_uses = &placements[placements.partition_point(|at| at.source == Source::Local)..];
        if global_uses.len() == 1
            && global_uses[0].source == Source::Global
            && let Some(severity) = severities.lone_global_label.label()
        {
            consider(LONE_GLOBAL, severity, name, vec![(name.as_str(), global_uses)]);
        }
        folded.entry(name.to_lowercase()).or_default().push((name, placements));
    }
    for (fold, spellings) in folded {
        if spellings.len() > 1 {
            consider(CASE_ONLY, "warning", &fold, spellings);
        }
    }
    let mut truncated = total_findings > kept.len();
    let mut findings = Vec::with_capacity(kept.len());
    for (key, (rule, severity, spellings)) in kept {
        let finding = detail(key, rule, severity, &spellings);
        truncated |= finding.total_names > MAX_NAMES || finding.names.iter().any(|usage| usage.total_placements > MAX_PLACEMENTS);
        findings.push(finding);
    }
    Report { findings, total_findings, total_errors, truncated }
}

impl Project {
    /// Check label spellings across the project at default severities without applying waivers or
    /// editing the project.
    pub fn check_label_names(&self) -> Report {
        self.check_label_names_with(&Severities::default())
    }

    /// Check label spellings across the project with the given severities without applying waivers
    /// or editing the project.
    pub fn check_label_names_with(&self, severities: &Severities) -> Report {
        evaluate(self, severities, &mut Screen::default())
    }
}

#[cfg(test)]
mod tests;
