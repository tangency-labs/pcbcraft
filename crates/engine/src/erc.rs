//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were. Subsequent rules check bus names
//! and bus entry assignments ([`Project::check_buses`]), unmatched hierarchical labels on
//! sheets without a parent placement ([`hierarchy_pairing::check`]), undriven inputs, conflicting
//! drivers, pin-type and interface conflicts, voltage ratings, polarized capacitor DC orientation
//! ([`capacitor_polarity`]), connected `no_connect`-type pins, conflicting authored net names and
//! label names, and (when enabled for the run through `severities`) lone global labels. A run
//! leaves out findings that a waiver of the project accepts and lists them apart ([`waivers`]);
//! `schematic.check_no_connects` ignores waivers and still reports them.

use crate::{CommandError, Project, Session, buses, no_connect, schematic::ElectricalType};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use waivers::{Screen, StaleWaiver, Waived};
mod budget;
pub mod capacitor_polarity;
pub mod conflict_table;
pub mod hierarchy_pairing;
pub mod label_names;
pub mod multiply_driven;
pub mod net_names;
mod net_pins;
pub mod pin_conflict;
pub mod undriven_input;
pub mod voltage_rating;
pub mod waivers;
pub use conflict_table::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind, DefaultCell};

/// Run every registered rule on the current revision and keep the result as the session's report.
pub const RUN: &str = "schematic.run_erc";
/// Read the session's latest report and whether it still matches the current revision.
pub const REPORT: &str = "schematic.erc_report";

/// How a configurable finding rule is reported. `Ignore` skips it entirely.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    #[default]
    Ignore,
    Warning,
    Error,
}

impl Severity {
    /// The finding's severity text, or `None` when the rule is ignored.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Ignore => None,
            Self::Warning => Some("warning"),
            Self::Error => Some("error"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "ignore" => Some(Self::Ignore),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Severities for the configurable finding rules, given to `schematic.run_erc` as
/// `severities`. Each omitted rule keeps its default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Severities {
    /// A global label whose name no other global label or power symbol uses. Default: ignore.
    #[serde(default)]
    pub lone_global_label: Severity,
}

impl Severities {
    /// Validate and decode a `severities` JSON object: every entry must name a known configurable
    /// rule and map it to the string `"ignore"`, `"warning"` or `"error"`. Omitted rules keep
    /// their default.
    pub(crate) fn from_value(value: &Value) -> Result<Self, CommandError> {
        const ERROR: &str = "`severities` must map lone_global_label to ignore, warning or error";
        let Some(map) = value.as_object() else {
            return Err(CommandError::InvalidParams(ERROR.into()));
        };
        let mut severities = Self::default();
        for (key, level) in map {
            match key.as_str() {
                "lone_global_label" => {
                    severities.lone_global_label =
                        level.as_str().and_then(Severity::parse).ok_or_else(|| CommandError::InvalidParams(ERROR.into()))?;
                }
                _ => return Err(CommandError::InvalidParams(ERROR.into())),
            }
        }
        Ok(severities)
    }

    /// Read the optional `severities` parameter: absent means the defaults (every configurable
    /// rule ignored); a present value must name only known rules with `ignore`, `warning` or
    /// `error`, otherwise the call fails with `InvalidParams`.
    fn from_params(params: &Value) -> Result<Self, CommandError> {
        match params.get("severities") {
            Some(value) => Self::from_value(value),
            None => Ok(Self::default()),
        }
    }
}

/// One registered rule: a stable machine identity, a display title and its evaluator.
pub struct Rule {
    /// Stable rule identity; never reused for a different check.
    pub id: &'static str,
    /// Plain label for reports and the editor.
    pub title: &'static str,
    kind: RuleKind,
}

#[derive(Clone, Copy)]
enum RuleKind {
    NoConnect,
    Bus,
    HierarchyPairing,
    UndrivenInput,
    MultiplyDriven,
    PinConflict,
    VoltageRating,
    CapacitorPolarity,
    ConnectedPin,
    NetNames,
    LabelNames,
}

impl Rule {
    /// Evaluate without applying project waivers.
    pub fn evaluate(&self, project: &Project, revision: u64) -> RuleResult {
        self.evaluate_with(project, revision, &Severities::default())
    }

    /// Evaluate this rule with per-run severity overrides, without applying project waivers or
    /// changing the project.
    pub fn evaluate_with(&self, project: &Project, revision: u64, severities: &Severities) -> RuleResult {
        self.screened_with(project, revision, &mut Screen::default(), severities)
    }

    pub(crate) fn screened(&self, project: &Project, revision: u64, screen: &mut Screen) -> RuleResult {
        self.screened_with(project, revision, screen, &Severities::default())
    }

    /// Dispatch to this rule's reference evaluator. Only `LabelNames` reads `severities` (for
    /// `lone_global_label`); the other rules ignore it.
    pub(crate) fn screened_with(&self, project: &Project, revision: u64, screen: &mut Screen, severities: &Severities) -> RuleResult {
        match self.kind {
            RuleKind::NoConnect => RuleResult::NoConnectCheck(project.screen_no_connects(revision, screen)),
            RuleKind::Bus => RuleResult::BusCheck(project.check_buses(screen)),
            RuleKind::HierarchyPairing => RuleResult::HierarchyPairing(hierarchy_pairing::screen(project, revision, screen)),
            RuleKind::UndrivenInput => RuleResult::UndrivenInputCheck(undriven_input::screen(project, revision, screen)),
            RuleKind::MultiplyDriven => RuleResult::MultiplyDrivenCheck(multiply_driven::screen(project, revision, screen)),
            RuleKind::PinConflict => RuleResult::PinConflictCheck(project.screen_pin_conflicts(revision, &ConflictTable::defaults(), screen)),
            RuleKind::VoltageRating => RuleResult::VoltageRating(voltage_rating::screen(project, revision, screen)),
            RuleKind::CapacitorPolarity => capacitor_polarity::evaluate(project, revision, screen),
            RuleKind::ConnectedPin => no_connect_pin_connected_rule(project, revision, &no_connect::PinConnectivity::collect(project)),
            RuleKind::NetNames => RuleResult::NetNames(net_names::evaluate(project)),
            RuleKind::LabelNames => RuleResult::LabelNames(label_names::evaluate(project, severities)),
        }
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", kind: RuleKind::NoConnect };

/// The bus rule: unnamed buses, buses whose labels disagree, and entries that reach no single
/// member of their bus.
pub const BUS: Rule = Rule { id: "bus", title: "Bus names and entries", kind: RuleKind::Bus };

/// The hierarchy pairing rule: unmatched hierarchical labels on sheets without a parent placement.
pub const HIERARCHY_PAIRING: Rule = Rule { id: "hierarchy_pairing", title: "Unmatched hierarchical labels", kind: RuleKind::HierarchyPairing };

/// Warn once per resolved net containing inputs but no driver.
pub const UNDRIVEN_INPUT: Rule = Rule { id: undriven_input::RULE_ID, title: "Undriven input nets", kind: RuleKind::UndrivenInput };

/// Report conflicting physical drivers once per resolved net.
pub const MULTIPLY_DRIVEN: Rule = Rule { id: multiply_driven::RULE_ID, title: "Conflicting drivers", kind: RuleKind::MultiplyDriven };

/// The per-net pin-type and hierarchical-interface conflict rule.
pub const PIN_CONFLICT: Rule = Rule { id: pin_conflict::RULE_ID, title: "Pin-type and interface conflicts", kind: RuleKind::PinConflict };

/// The voltage rating rule: parts whose declared voltage is over the usable share of their rating.
pub const VOLTAGE_RATING: Rule = Rule { id: "voltage_rating", title: "Voltage ratings", kind: RuleKind::VoltageRating };

/// Pin of effective type `no_connect` connected to any net (wire, stub, label or direct contact).
pub const NO_CONNECT_PIN_CONNECTED: Rule = Rule { id: "no_connect_pin_connected", title: "Connected no-connect pins", kind: RuleKind::ConnectedPin };

/// Net carrying more than one distinct authored label or power symbol name.
pub const NET_NAMES: Rule = Rule { id: "net_names", title: "Net name conflicts", kind: RuleKind::NetNames };

/// Label names that differ only in case, or are used by both a local and a global label; and,
/// when `lone_global_label` is not ignored for the run (default: ignore), a global label with no
/// other global label or power symbol of the same name.
pub const LABEL_NAMES: Rule = Rule { id: "label_names", title: "Label name conflicts", kind: RuleKind::LabelNames };

/// Polarized capacitors with their positive terminal at the lower DC potential.
pub const CAPACITOR_POLARITY: Rule = Rule { id: capacitor_polarity::RULE_ID, title: "Capacitor polarity", kind: RuleKind::CapacitorPolarity };

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[
    NO_CONNECT,
    BUS,
    HIERARCHY_PAIRING,
    UNDRIVEN_INPUT,
    MULTIPLY_DRIVEN,
    PIN_CONFLICT,
    VOLTAGE_RATING,
    CAPACITOR_POLARITY,
    NO_CONNECT_PIN_CONNECTED,
    NET_NAMES,
    LABEL_NAMES,
];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Evaluate one part for `no_connect_pin_connected`, returning the pin checks performed.
fn no_connect_pin_connected_part(
    project: &Project,
    part: &crate::PartInstance,
    connectivity: &no_connect::PinConnectivity,
    findings: &mut Vec<no_connect::Finding>,
    total_findings: &mut usize,
) -> usize {
    let pins = part.definition.pins();
    for pin in pins {
        connected_pin(project, part, pin, connectivity, findings, total_findings);
    }
    pins.len()
}

fn connected_pin(
    project: &Project,
    part: &crate::PartInstance,
    pin: &crate::schematic::PinDefinition,
    connectivity: &no_connect::PinConnectivity,
    findings: &mut Vec<no_connect::Finding>,
    total_findings: &mut usize,
) {
    if project.effective_pin(part, pin).1 == ElectricalType::NoConnect && connectivity.connected(part.ordinal, &pin.number, true) {
        *total_findings += 1;
        if findings.len() < no_connect::MAX_FINDINGS {
            let target = no_connect::Target { part: part.id(), terminal: pin.number.clone() };
            findings.push(no_connect::Finding {
                key: format!("{}/{}/{}", NO_CONNECT_PIN_CONNECTED.id, target.part, target.terminal),
                rule: NO_CONNECT_PIN_CONNECTED.id,
                severity: "error",
                appearances: connectivity.appearances(project, part.ordinal, &pin.number),
                target,
            });
        }
    }
}

/// Report every placed pin whose effective electrical type is `no_connect` and that is connected
/// to any net. The selected alternate, if any, determines the type. An intentional no-connect
/// marker never suppresses this error.
fn no_connect_pin_connected_rule(project: &Project, revision: u64, connectivity: &no_connect::PinConnectivity) -> RuleResult {
    let mut findings = Vec::new();
    let mut total_findings = 0;
    for part in project.components.values() {
        no_connect_pin_connected_part(project, part, connectivity, &mut findings, &mut total_findings);
    }
    let truncated = total_findings > findings.len();
    RuleResult::PinFindings(PinFindingsReport { project: project.id(), revision, findings, total_findings, truncated })
}

/// Bounded pin-addressed findings from a single ERC rule on one project snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct PinFindingsReport {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<no_connect::Finding>,
    pub total_findings: usize,
    pub truncated: bool,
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
    /// The per-net pin-type and hierarchical-interface conflict report.
    PinConflictCheck(pin_conflict::Report),
    /// Parts over their voltage limit, and parts that could not be compared.
    VoltageRating(voltage_rating::Report),
    /// Reversed polarized capacitors, and polarized parts that could not be checked.
    CapacitorPolarity(capacitor_polarity::Report),
    /// Pin-addressed findings from a single ERC rule.
    PinFindings(PinFindingsReport),
    /// Net-name conflicts with exact totals and up to 256 findings, 64 authored names per
    /// finding and 16 placements per name.
    NetNames(net_names::Report),
    /// Case-only differences, local/global reuse and, when not ignored for the run, lone global
    /// labels at that run's severity.
    LabelNames(label_names::Report),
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
            Self::PinConflictCheck(report) => report.total_findings,
            Self::VoltageRating(report) => report.total_findings,
            Self::CapacitorPolarity(report) => report.total_findings,
            Self::PinFindings(report) => report.total_findings,
            Self::NetNames(report) => report.total_findings,
            Self::LabelNames(report) => report.total_findings,
        }
    }

    /// How many of [`Self::total_findings`] are errors rather than warnings, including findings
    /// beyond the detailed list. Every unmatched hierarchical label and connected no-connect pin
    /// is an error; net-name conflicts are warnings. A lone global label counts when its run
    /// severity is error.
    pub fn total_errors(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_errors,
            Self::BusCheck(report) => report.total_errors,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(_) => 0,
            Self::MultiplyDrivenCheck(report) => report.total_errors,
            Self::PinConflictCheck(report) => report.error_count,
            Self::VoltageRating(report) => report.total_errors,
            Self::CapacitorPolarity(report) => report.total_findings,
            Self::PinFindings(report) => report.total_findings,
            Self::NetNames(_) => 0,
            Self::LabelNames(report) => report.total_errors,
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
            Self::PinConflictCheck(report) => report.truncated,
            Self::VoltageRating(report) => report.truncated,
            Self::CapacitorPolarity(report) => report.truncated,
            Self::PinFindings(report) => report.truncated,
            Self::NetNames(report) => report.truncated,
            Self::LabelNames(report) => report.truncated,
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

    /// Return the pin-conflict report for this rule only.
    pub fn pin_conflict(&self) -> Option<&pin_conflict::Report> {
        match self {
            Self::PinConflictCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the voltage rating report, when it is that rule's result.
    pub fn voltage_rating(&self) -> Option<&voltage_rating::Report> {
        match self {
            Self::VoltageRating(report) => Some(report),
            _ => None,
        }
    }

    /// This result as a pin-findings report, when it comes from a pin-level rule.
    pub fn pin_findings(&self) -> Option<&PinFindingsReport> {
        match self {
            Self::PinFindings(report) => Some(report),
            _ => None,
        }
    }

    /// This result as a net-name conflict report, when it comes from the net-names rule.
    pub fn net_names(&self) -> Option<&net_names::Report> {
        match self {
            Self::NetNames(report) => Some(report),
            _ => None,
        }
    }

    /// The label-name conflict report, when this is the label-names rule.
    pub fn label_names(&self) -> Option<&label_names::Report> {
        match self {
            Self::LabelNames(report) => Some(report),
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

/// One on-demand run over a single project snapshot. Runs with the same revision and severities
/// serialize identically: rules follow registry order and each rule orders its own findings.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub severities: Severities,
    pub rules: Vec<RuleRun>,
    /// Findings that count: those a waiver covers are only in `waived`.
    pub total_findings: usize,
    /// Accepted findings with their reasons, in rule order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waived: Vec<Waived>,
    /// Whether `waived` leaves out entries, or places of a pin, to keep the report within one reply.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waived_truncated: bool,
    /// Waivers whose finding changed or is gone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stale_waivers: Vec<StaleWaiver>,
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
    /// Build the current-result command payload. Deferred callers can do this on the
    /// worker, but must still validate and publish the source before sending the reply.
    pub fn current_reply(&self) -> Value {
        json!(budget::current(self))
    }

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

    /// The pin-conflict rule's report.
    pub fn pin_conflict(&self) -> Option<&pin_conflict::Report> {
        self.rules.iter().find_map(|run| run.result.pin_conflict())
    }

    /// Reversed capacitors and those whose orientation could not be checked.
    pub fn capacitor_polarity(&self) -> Option<&capacitor_polarity::Report> {
        self.rules.iter().find_map(|run| match &run.result {
            RuleResult::CapacitorPolarity(report) => Some(report),
            _ => None,
        })
    }

    /// The voltage rating rule's report, which the schematic findings list navigates.
    pub fn voltage_rating(&self) -> Option<&voltage_rating::Report> {
        self.rules.iter().find_map(|run| run.result.voltage_rating())
    }

    /// Every pin-addressed finding across all pin-findings rules, in registry order.
    pub fn pin_findings(&self) -> impl Iterator<Item = &no_connect::Finding> {
        self.rules.iter().filter_map(|run| run.result.pin_findings()).flat_map(|report| report.findings.iter())
    }

    /// The findings report for one registered pin-findings rule by its stable id.
    pub fn rule_pin_findings(&self, rule_id: &str) -> Option<&PinFindingsReport> {
        self.rules.iter().find(|run| run.rule == rule_id).and_then(|run| run.result.pin_findings())
    }

    /// The net-name conflict rule's report, if present in this run.
    pub fn net_names(&self) -> Option<&net_names::Report> {
        self.rules.iter().find_map(|run| run.result.net_names())
    }

    /// The label-name conflict rule's report, if present in this run.
    pub fn label_names(&self) -> Option<&label_names::Report> {
        self.rules.iter().find_map(|run| run.result.label_names())
    }

    /// Whether any rule in this report omitted detailed items that its totals count.
    pub fn truncated(&self) -> bool {
        self.rules.iter().any(|run| run.truncated)
    }
}

/// Runtime authority for a deferred or background ERC run, independent of open views or boards.
#[derive(Clone, Debug)]
pub struct ErcSource {
    snapshot: Arc<Project>,
    session: Arc<()>,
    severities: Severities,
    opening: u64,
    revision: u64,
}

impl ErcSource {
    /// Revision captured when the check started.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Reject a different session, project close/reopen, or any edit/Undo/Redo since capture.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|p| Arc::ptr_eq(&p, &self.snapshot))
    }
}

/// Bounded progress snapshot for an in-flight ERC job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErcProgress {
    pub revision: u64,
    pub stage: &'static str,
    pub completed: usize,
    pub total: usize,
}

impl ErcProgress {
    /// Normalized completion fraction in `0.0..=1.0`.
    pub fn fraction(self) -> f32 {
        if self.total == 0 { 1.0 } else { (self.completed as f32 / self.total as f32).clamp(0.0, 1.0) }
    }
}

mod batch;
pub use batch::ErcJob;

/// Evaluate every registered rule on `project`, stamped with `revision`, and apply its waivers.
/// Read-only.
pub fn run(project: &Project, revision: u64) -> Report {
    run_with(project, revision, Severities::default())
}

/// Evaluate every registered rule with the given severities and apply its waivers. Read-only.
pub fn run_with(project: &Project, revision: u64, severities: Severities) -> Report {
    let mut screen = Screen::new(project.erc_waivers());
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = rule.screened_with(project, revision, &mut screen, &severities);
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    finish_report(project, revision, severities, rules, screen)
}

/// Both execution paths apply the same waiver accounting and complete-frame limit.
fn finish_report(project: &Project, revision: u64, severities: Severities, rules: Vec<RuleRun>, screen: Screen<'_>) -> Report {
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    let (waived, stale_waivers) = screen.finish();
    let mut report = Report { project: project.id(), revision, severities, rules, total_findings, waived, waived_truncated: false, stale_waivers };
    budget::fit(&mut report, budget::MAX_FRAME_BYTES);
    report
}

impl Session {
    /// Validate scope and parameters synchronously and capture an immutable snapshot job that
    /// can evaluate ERC off the editor thread without touching session state.
    pub fn prepare_erc(&self, params: &Value) -> Result<ErcJob, CommandError> {
        self.authorize_command(RUN)?;
        self.refuse_stale(RUN, params)?;
        self.validate_project_command(RUN, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(ErcJob::new(ErcSource {
            snapshot,
            session: self.clearance_identity.clone(),
            severities: Severities::from_params(params)?,
            opening: self.history_root_revision(),
            revision: self.revision(),
        }))
    }

    /// Publish a completed ERC report atomically only if the captured opening and revision are
    /// still current. Stale or unauthorized sessions refuse without touching kept state.
    /// Installation alone does not materialize a command reply on the editor thread.
    pub fn publish_erc(&mut self, source: &ErcSource, report: Arc<Report>) -> Result<(), CommandError> {
        self.authorize_command(RUN)?;
        if !source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        self.erc = Some(report);
        Ok(())
    }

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
    pub(crate) fn run_erc(&mut self, params: &Value) -> Result<(), CommandError> {
        let report = run_with(self.open_project()?, self.revision(), Severities::from_params(params)?);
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
            Some((report, Status::Current)) => report.current_reply(),
        })
    }
}

#[cfg(test)]
thread_local! { pub(crate) static RELEASED_BUS_NAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn reset_observed() {
    batch::OBSERVED.set(0);
}

#[cfg(test)]
pub(crate) fn observed_count() -> usize {
    batch::OBSERVED.get()
}

#[cfg(test)]
mod tests;
