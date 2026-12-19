//! Label name conflicts: authored names that look alike but do not connect as intended.
//!
//! Project-wide rules, independent of wiring:
//! - `case_only_names`: two or more authored names (local labels, global labels or power
//!   symbols) that are equal after Unicode lowercasing (`str::to_lowercase`) but differ in
//!   their bytes, such as `CLK` and `clk`. Names never connect by case, so these are usually
//!   a typing mistake.
//! - `local_global_same_name`: one name used by at least one local label and at least one
//!   global label. A local label only joins its own sheet, so the two may not be the same net.
//!
//! - `lone_global_label` (ignored by default): a single global label without another global
//!   label or power symbol of the same resolved spelling.
//!
//! Bus labels and hierarchical interface labels do not participate, matching [`super::net_names`].
//! These rules only report; they never change connectivity or which name a net shows.

use super::Severities;
use super::net_names::{self, MAX_FINDINGS, MAX_NAMES, MAX_PLACEMENTS, NameUse, Placement, Source};
use crate::Project;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Finding rule for names that differ only in letter case.
pub const CASE_ONLY: &str = "case_only_names";
/// Finding rule for one name used by both a local and a global label.
pub const LOCAL_GLOBAL: &str = "local_global_same_name";

/// A global label with no other global use of its name.
pub const LONE_GLOBAL: &str = "lone_global_label";

/// Accumulate scope while visiting placements, retaining only the first global label index.
#[derive(Default)]
pub(super) struct Scope {
    pub(super) local: bool,
    pub(super) global: Option<usize>,
    global_uses: usize,
}

impl Scope {
    /// Record one placement of the name: a local label sets `local`; a global label keeps its
    /// first index in `global` and counts as a global use; a power symbol counts as a global
    /// use only.
    pub(super) fn visit(&mut self, index: usize, source: Source) {
        match source {
            Source::Local => self.local = true,
            Source::Global => {
                self.global.get_or_insert(index);
                self.global_uses += 1;
            }
            Source::Power => self.global_uses += 1,
        }
    }

    /// The global label's placement index and severity text when the name has exactly one
    /// global use, that use is a global label (not a power symbol), and `lone_global_label`
    /// is not ignored in `severities`; otherwise `None`.
    pub(super) fn lone(&self, severities: &Severities) -> Option<(usize, &'static str)> {
        if self.global_uses != 1 {
            return None;
        }
        Some((self.global?, severities.lone_global_label.label()?))
    }
}

/// One label-name finding: a conflict between names, or a lone global label. Keys come from the
/// names involved, never report ordering.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// Every name involved, in byte order, each with its placements.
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

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Candidate<'a> {
    CaseOnly(&'a str),
    LocalGlobal(&'a str),
    LoneGlobal(&'a str, usize, &'static str),
}

/// Build one bounded `NameUse`, keeping at most `MAX_PLACEMENTS` in canonical placement order.
fn bounded_name_use<'a>(name: &str, placements: impl Iterator<Item = &'a Placement>, truncated: &mut bool) -> NameUse {
    let mut kept = Vec::new();
    let mut total_placements = 0;
    for placement in placements {
        total_placements += 1;
        net_names::push_bounded_placement(&mut kept, placement);
    }
    *truncated |= total_placements > MAX_PLACEMENTS;
    NameUse { name: name.to_owned(), placements: kept.into_iter().cloned().collect(), total_placements }
}

/// Report case-only and local/global name conflicts over every sheet, plus lone global labels
/// when `severities.lone_global_label` is not ignore (at that severity), sorted by key. Lone
/// findings at error severity count in `total_errors`, including those beyond the finding cap.
pub(super) fn evaluate(project: &Project, severities: &Severities) -> Report {
    let (anchors, _) = net_names::authored_names(project);
    let mut by_name = BTreeMap::<&str, Vec<&Placement>>::new();
    for (name, placement) in anchors.values() {
        by_name.entry(name.as_str()).or_default().push(placement);
    }
    let mut folded = BTreeMap::<String, Vec<&str>>::new();
    for &name in by_name.keys() {
        folded.entry(name.to_lowercase()).or_default().push(name);
    }
    let mut kept = BTreeSet::new();
    let mut total_findings = 0;
    let mut total_errors = 0;
    for (fold, names) in &folded {
        if names.len() > 1 {
            total_findings += 1;
            let key = format!("{CASE_ONLY}/{}", crate::nets::display::token(fold));
            kept.insert((key, Candidate::CaseOnly(fold.as_str())));
            if kept.len() > MAX_FINDINGS {
                kept.pop_last();
            }
        }
    }
    for (&name, placements) in &by_name {
        let mut scope = Scope::default();
        for (index, at) in placements.iter().enumerate() {
            scope.visit(index, at.source);
        }
        if let Some((index, severity)) = scope.lone(severities) {
            total_findings += 1;
            total_errors += usize::from(severity == "error");
            let key = format!("{}/{}", LONE_GLOBAL, crate::nets::display::token(name));
            kept.insert((key, Candidate::LoneGlobal(name, index, severity)));
            if kept.len() > MAX_FINDINGS {
                kept.pop_last();
            }
        }
        if scope.local && scope.global.is_some() {
            total_findings += 1;
            let key = format!("{LOCAL_GLOBAL}/{}", crate::nets::display::token(name));
            kept.insert((key, Candidate::LocalGlobal(name)));
            if kept.len() > MAX_FINDINGS {
                kept.pop_last();
            }
        }
    }
    let mut findings = Vec::with_capacity(kept.len());
    let mut truncated = total_findings > kept.len();
    for (key, candidate) in kept {
        match candidate {
            Candidate::CaseOnly(fold) => {
                let spellings = &folded[fold];
                let total_names = spellings.len();
                truncated |= total_names > MAX_NAMES;
                let mut names = Vec::with_capacity(total_names.min(MAX_NAMES));
                for &name in spellings.iter().take(MAX_NAMES) {
                    names.push(bounded_name_use(name, by_name[name].iter().copied(), &mut truncated));
                }
                findings.push(Finding { key, rule: CASE_ONLY, severity: "warning", names, total_names });
            }
            Candidate::LoneGlobal(name, index, severity) => {
                let placement = by_name[name][index].clone();
                let usage = NameUse { name: name.to_owned(), placements: vec![placement], total_placements: 1 };
                findings.push(Finding { key, rule: LONE_GLOBAL, severity, names: vec![usage], total_names: 1 });
            }
            Candidate::LocalGlobal(name) => {
                let labels = by_name[name].iter().copied().filter(|at| at.source != Source::Power);
                let usage = bounded_name_use(name, labels, &mut truncated);
                findings.push(Finding { key, rule: LOCAL_GLOBAL, severity: "warning", names: vec![usage], total_names: 1 });
            }
        }
    }
    Report { findings, total_findings, total_errors, truncated }
}

impl Project {
    /// Report names that differ only in case, and names used by both a local and a global
    /// label, over the whole project, at the default severities (lone global labels ignored).
    /// Read-only.
    pub fn check_label_names(&self) -> Report {
        self.check_label_names_with(&Severities::default())
    }

    /// Check label names at the specified severities without changing the project.
    pub fn check_label_names_with(&self, severities: &Severities) -> Report {
        evaluate(self, severities)
    }
}

#[cfg(test)]
mod tests;
