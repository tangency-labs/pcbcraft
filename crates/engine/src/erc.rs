//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were. The second rule checks bus
//! names and bus entry assignments ([`Project::check_buses`]). The third rule reports
//! hierarchical labels on sheets without a parent sheet-symbol placement ([`hierarchy_pairing::check`]).
//! The net-level rules follow: undriven inputs ([`undriven_input::check`]), conflicting drivers
//! ([`multiply_driven::check`]) and open-collector or open-emitter nets without a pull resistor
//! ([`missing_pull::check`]). Finally, [`net_population`] checks single-pin and optionally passive-only nets.

use crate::{CommandError, Project, Session, buses, no_connect};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub mod conflict_table;
pub mod hierarchy_pairing;
pub mod missing_pull;
pub mod multiply_driven;
mod net_pins;
pub mod net_population;
pub mod undriven_input;
pub use conflict_table::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind, DefaultCell};

/// Run every registered rule on the current revision and keep the result as the session's report.
pub const RUN: &str = "schematic.run_erc";
/// Read the session's latest report and whether it still matches the current revision.
pub const REPORT: &str = "schematic.erc_report";

/// One registered rule: a stable machine identity, a display title and its evaluator.
pub struct Rule {
    /// Stable rule identity; never reused for a different check.
    pub id: &'static str,
    /// Plain label for reports and the editor.
    pub title: &'static str,
    evaluate: fn(&Project, u64, bool) -> RuleResult,
}

impl Rule {
    /// Evaluate only this rule on `project`, stamped with `revision`. Read-only.
    pub fn evaluate(&self, project: &Project, revision: u64) -> RuleResult {
        (self.evaluate)(project, revision, false)
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", evaluate: no_connect_rule };

/// The bus rule: unnamed buses, buses whose labels disagree, and entries that reach no single
/// member of their bus.
pub const BUS: Rule = Rule { id: "bus", title: "Bus names and entries", evaluate: bus_rule };

/// The hierarchy pairing rule: unmatched hierarchical labels on sheets without a parent placement.
pub const HIERARCHY_PAIRING: Rule = Rule { id: "hierarchy_pairing", title: "Unmatched hierarchical labels", evaluate: hierarchy_pairing_rule };

/// Warn once per resolved net containing inputs but no driver.
pub const UNDRIVEN_INPUT: Rule = Rule { id: undriven_input::RULE_ID, title: "Undriven input nets", evaluate: undriven_input_rule };

/// Report conflicting physical drivers once per resolved net.
pub const MULTIPLY_DRIVEN: Rule = Rule { id: multiply_driven::RULE_ID, title: "Conflicting drivers", evaluate: multiply_driven_rule };

/// Warn once per resolved net with open-collector or open-emitter pins and no pull resistor.
pub const MISSING_PULL: Rule = Rule { id: missing_pull::RULE_ID, title: "Missing pull resistors", evaluate: missing_pull_rule };

/// Warn about wired or named nets reaching only one physical pin.
pub const SINGLE_PIN_NET: Rule = Rule {
    id: "single_pin_net",
    title: "Single-pin nets",
    evaluate: |project, revision, _| RuleResult::SinglePinNetCheck(net_population::Check::Single.run(project, revision)),
};

/// Opt-in warning for nets of two or more passive pins.
pub const PASSIVE_ONLY_NET: Rule = Rule {
    id: "passive_only_net",
    title: "Passive-only nets",
    evaluate: |project, revision, strict| RuleResult::PassiveOnlyNetCheck(net_population::Check::Passive { strict }.run(project, revision)),
};

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[NO_CONNECT, BUS, HIERARCHY_PAIRING, UNDRIVEN_INPUT, MULTIPLY_DRIVEN, MISSING_PULL, SINGLE_PIN_NET, PASSIVE_ONLY_NET];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Reuse the existing focused evaluator; its report, keys and limits are unchanged.
fn no_connect_rule(project: &Project, revision: u64, _: bool) -> RuleResult {
    RuleResult::NoConnectCheck(project.check_no_connects(revision))
}

/// Evaluate every sheet's buses and entries; the revision is stamped by the report.
fn bus_rule(project: &Project, _revision: u64, _: bool) -> RuleResult {
    RuleResult::BusCheck(project.check_buses())
}

/// Report hierarchical labels on sheets without a parent placement across the project.
fn hierarchy_pairing_rule(project: &Project, revision: u64, _: bool) -> RuleResult {
    RuleResult::HierarchyPairing(hierarchy_pairing::check(project, revision))
}

fn undriven_input_rule(project: &Project, revision: u64, _: bool) -> RuleResult {
    RuleResult::UndrivenInputCheck(undriven_input::check(project, revision))
}

fn multiply_driven_rule(project: &Project, revision: u64, _: bool) -> RuleResult {
    RuleResult::MultiplyDrivenCheck(multiply_driven::check(project, revision))
}

fn missing_pull_rule(project: &Project, revision: u64, _: bool) -> RuleResult {
    RuleResult::MissingPullCheck(missing_pull::check(project, revision))
}

/// The output of one rule, in that rule's existing result shape.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResult {
    /// The no-connect evaluator's report, exactly as `schematic.check_no_connects` returns it.
    NoConnectCheck(no_connect::Report),
    /// The bus rule's findings.
    BusCheck(buses::Report),
    /// Unmatched hierarchical label findings for sheets without a parent placement.
    HierarchyPairing(hierarchy_pairing::Report),
    /// Input nets without a driving terminal.
    UndrivenInputCheck(undriven_input::Report),
    /// Conflicting physical drivers.
    MultiplyDrivenCheck(multiply_driven::Report),
    /// Open-collector and open-emitter nets without a pull resistor.
    MissingPullCheck(missing_pull::Report),
    /// Wired or named nets with one physical pin.
    SinglePinNetCheck(net_population::Report),
    /// Passive-only nets in strict mode.
    PassiveOnlyNetCheck(net_population::Report),
}

impl RuleResult {
    /// Exact finding count for this rule, including findings beyond the detailed list.
    pub fn total_findings(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_findings,
            Self::BusCheck(report) => report.total_findings,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(report) => report.total_findings,
            Self::MultiplyDrivenCheck(report) => report.total_findings,
            Self::MissingPullCheck(report) => report.total_findings,
            Self::SinglePinNetCheck(report) | Self::PassiveOnlyNetCheck(report) => report.total_findings,
        }
    }

    /// How many of [`Self::total_findings`] are errors rather than warnings, including findings
    /// beyond the detailed list. Every unmatched hierarchical label is an error.
    pub fn total_errors(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_errors,
            Self::BusCheck(report) => report.total_errors,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(_) => 0,
            Self::MultiplyDrivenCheck(report) => report.total_errors,
            Self::MissingPullCheck(_) | Self::SinglePinNetCheck(_) | Self::PassiveOnlyNetCheck(_) => 0,
        }
    }

    /// Whether the detailed lists omit findings or markers that the totals count.
    pub fn truncated(&self) -> bool {
        match self {
            Self::NoConnectCheck(report) => report.truncated,
            Self::BusCheck(report) => report.truncated,
            Self::HierarchyPairing(report) => report.truncated,
            Self::UndrivenInputCheck(report) => report.truncated,
            Self::MultiplyDrivenCheck(report) => report.truncated,
            Self::MissingPullCheck(report) => report.truncated,
            Self::SinglePinNetCheck(report) | Self::PassiveOnlyNetCheck(report) => report.truncated,
        }
    }

    /// This result as the no-connect report, when it is the no-connect rule's result.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        match self {
            Self::NoConnectCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the bus report, when it is the bus rule's result.
    pub fn bus(&self) -> Option<&buses::Report> {
        match self {
            Self::BusCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the hierarchy pairing report, when it is that rule's result.
    pub fn hierarchy_pairing(&self) -> Option<&hierarchy_pairing::Report> {
        match self {
            Self::HierarchyPairing(report) => Some(report),
            _ => None,
        }
    }

    /// Return the driver contention report for this rule only.
    pub fn multiply_driven(&self) -> Option<&multiply_driven::Report> {
        match self {
            Self::MultiplyDrivenCheck(report) => Some(report),
            _ => None,
        }
    }

    /// Return the undriven-input report for this rule only.
    pub fn undriven_input(&self) -> Option<&undriven_input::Report> {
        match self {
            Self::UndrivenInputCheck(report) => Some(report),
            _ => None,
        }
    }

    /// Return the missing-pull report for this rule only.
    pub fn missing_pull(&self) -> Option<&missing_pull::Report> {
        match self {
            Self::MissingPullCheck(report) => Some(report),
            _ => None,
        }
    }
}

/// One rule's entry in a report.
#[derive(Clone, Debug, Serialize)]
pub struct RuleRun {
    pub rule: &'static str,
    pub title: &'static str,
    pub total_findings: usize,
    pub truncated: bool,
    pub result: RuleResult,
}

/// One on-demand run over a single project snapshot. Two runs in the same mode on the same revision serialize
/// to identical bytes: rules follow registry order and each rule orders its own findings.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub strict: bool,
    pub rules: Vec<RuleRun>,
    pub total_findings: usize,
}

/// Whether a report describes the project as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The report ran on the current project and revision.
    Current,
    /// The project changed after the run; its findings must not be used until a rerun.
    Stale,
}

impl Report {
    /// Current only for the same project at the same revision. Session revisions never repeat,
    /// so a project edit, or an Undo or Redo of one, after the run always makes it stale.
    pub fn status(&self, project: uuid::Uuid, revision: u64) -> Status {
        if self.project == project && self.revision == revision { Status::Current } else { Status::Stale }
    }

    /// How many findings of every rule are errors; the rest of `total_findings` are warnings.
    pub fn total_errors(&self) -> usize {
        self.rules.iter().map(|run| run.result.total_errors()).sum()
    }

    /// The no-connect rule's report, which the schematic findings list navigates.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        self.rules.iter().find_map(|run| run.result.no_connect())
    }

    /// The bus rule's report.
    pub fn bus(&self) -> Option<&buses::Report> {
        self.rules.iter().find_map(|run| run.result.bus())
    }

    /// The hierarchy pairing rule's report, which the schematic findings list navigates.
    pub fn hierarchy_pairing(&self) -> Option<&hierarchy_pairing::Report> {
        self.rules.iter().find_map(|run| run.result.hierarchy_pairing())
    }

    /// The driver contention report, if present in this run.
    pub fn multiply_driven(&self) -> Option<&multiply_driven::Report> {
        self.rules.iter().find_map(|run| run.result.multiply_driven())
    }

    /// The undriven-input rule's report, if present in this run.
    pub fn undriven_input(&self) -> Option<&undriven_input::Report> {
        self.rules.iter().find_map(|run| run.result.undriven_input())
    }

    /// The missing-pull rule's report, if present in this run.
    pub fn missing_pull(&self) -> Option<&missing_pull::Report> {
        self.rules.iter().find_map(|run| run.result.missing_pull())
    }

    /// The single-pin rule's report.
    pub fn single_pin_net(&self) -> Option<&net_population::Report> {
        self.rules.iter().find_map(|run| match &run.result {
            RuleResult::SinglePinNetCheck(report) => Some(report),
            _ => None,
        })
    }

    /// The passive-only rule's report, disabled unless strict mode was requested.
    pub fn passive_only_net(&self) -> Option<&net_population::Report> {
        self.rules.iter().find_map(|run| match &run.result {
            RuleResult::PassiveOnlyNetCheck(report) => Some(report),
            _ => None,
        })
    }
}

/// Evaluate every registered rule on `project`, stamped with `revision`. Read-only.
pub fn run(project: &Project, revision: u64) -> Report {
    run_with_strict(project, revision, false)
}

/// Run the registry, optionally checking passive-only nets as well.
pub fn run_with_strict(project: &Project, revision: u64, strict: bool) -> Report {
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = (rule.evaluate)(project, revision, strict);
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    Report { project: project.id(), revision, strict, rules, total_findings }
}

impl Session {
    /// The latest report of this project and its status against the current revision, if any.
    /// Opening, creating, importing or undoing into another project hides any other project's
    /// report as not run; edits to the same project keep its last run as stale.
    pub fn erc_report(&self) -> Option<(Arc<Report>, Status)> {
        let report = self.erc.clone()?;
        let project = self.project()?;
        if report.project != project.id() {
            return None;
        }
        let status = report.status(project.id(), self.revision());
        Some((report, status))
    }

    /// Run the registry on the current revision and keep the result. Changes no project state,
    /// history or revision; the caller has already checked scope and parameters.
    pub(crate) fn run_erc(&mut self, strict: bool) -> Result<(), CommandError> {
        let report = run_with_strict(self.open_project()?, self.revision(), strict);
        self.erc = Some(Arc::new(report));
        Ok(())
    }

    /// Answer both ERC commands from the kept report. Only a current report carries findings;
    /// a stale one names the revision it ran on and the rerun command, and nothing else.
    pub(crate) fn erc_reply(&self) -> Result<Value, CommandError> {
        self.open_project()?;
        Ok(match self.erc_report() {
            None => json!({"revision": self.revision(), "status": "not_run", "rerun": RUN}),
            Some((report, Status::Stale)) => {
                json!({"revision": self.revision(), "status": Status::Stale, "report_revision": report.revision, "rerun": RUN})
            }
            Some((report, Status::Current)) => json!({"revision": self.revision(), "status": Status::Current, "erc_report": report}),
        })
    }
}

#[cfg(test)]
mod tests;
