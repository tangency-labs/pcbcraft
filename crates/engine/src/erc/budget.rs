//! Fit the shared snapshot before either ERC command expands it into a JSON value.

use super::{
    Report, RuleResult, Status,
    pin_conflict::{self, Endpoint},
    waivers,
};
use serde::Serialize;
use std::io::{self, Write};

/// `pcbcraft_mcp::live::MAX_REPLY_BYTES`, including the result wrapper, excluding LF.
/// Neither ERC command has deprecation warnings.
pub(super) const MAX_FRAME_BYTES: usize = 16 << 20;

#[derive(Serialize)]
pub(super) struct Current<'a> {
    revision: u64,
    status: Status,
    erc_report: &'a Report,
}

/// Use the same shape to measure and return a current result.
pub(super) fn current(report: &Report) -> Current<'_> {
    Current { revision: report.revision, status: Status::Current, erc_report: report }
}

/// Count compact JSON, including string escaping, without allocating a second report.
fn bytes(value: &impl Serialize) -> usize {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    if serde_json::to_writer(&mut counter, value).is_err() { usize::MAX } else { counter.0 }
}

/// Drop whole trailing rows only. Changing `false` to `true` saves another byte per
/// truncation flag, so ignoring those savings is conservative.
fn trim<T: Serialize>(rows: &mut Vec<T>, excess: &mut usize, truncated: &mut bool) {
    while *excess > 0 {
        let Some(row) = rows.pop() else { break };
        *excess = excess.saturating_sub(bytes(&row).saturating_add(usize::from(!rows.is_empty())));
        *truncated = true;
    }
}

/// Keep one unit location per pin of a conflict. Returns whether that left any out.
fn collapse(finding: &mut pin_conflict::Finding) -> bool {
    let mut shortened = false;
    for member in &mut finding.members {
        if let Endpoint::Pin { appearances, .. } = &mut member.endpoint
            && appearances.len() > 1
        {
            appearances.truncate(1);
            shortened = true;
        }
    }
    shortened
}

/// Preserve all rule counts. First collapse repeated unit locations in conflict cells;
/// if necessary shorten detail lists in reverse registry order, retaining prefixes.
/// Waived findings are shortened last: they have no count of their own, only a flag.
pub(super) fn fit(report: &mut Report, limit: usize) {
    let budget = limit.saturating_sub(b"{\"result\":}".len());
    if bytes(&current(report)) <= budget {
        return;
    }
    for run in &mut report.rules {
        if let RuleResult::PinConflictCheck(conflicts) = &mut run.result {
            for finding in &mut conflicts.findings {
                if collapse(finding) {
                    conflicts.truncated = true;
                    run.truncated = true;
                }
            }
        }
    }
    for waived in &mut report.waived {
        if let waivers::Finding::PinConflict(finding) = &mut waived.finding {
            report.waived_truncated |= collapse(finding);
        }
    }
    let mut excess = bytes(&current(report)).saturating_sub(budget);
    for run in report.rules.iter_mut().rev() {
        if excess == 0 {
            break;
        }
        match &mut run.result {
            RuleResult::NoConnectCheck(r) => {
                trim(&mut r.wire_markers, &mut excess, &mut r.truncated);
                trim(&mut r.markers, &mut excess, &mut r.truncated);
                trim(&mut r.wire_findings, &mut excess, &mut r.truncated);
                trim(&mut r.findings, &mut excess, &mut r.truncated);
            }
            RuleResult::BusCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::HierarchyPairing(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::UndrivenInputCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::MultiplyDrivenCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::PinConflictCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::CapacitorPolarity(r) => {
                trim(&mut r.not_checked, &mut excess, &mut r.truncated);
                trim(&mut r.findings, &mut excess, &mut r.truncated);
            }
            RuleResult::VoltageRating(r) => {
                trim(&mut r.not_checked, &mut excess, &mut r.truncated);
                trim(&mut r.findings, &mut excess, &mut r.truncated);
            }
            RuleResult::MultipleNetNamesCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::MissingPullCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::SinglePinNetCheck(r) | RuleResult::PassiveOnlyNetCheck(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::LabelNames(r) => trim(&mut r.findings, &mut excess, &mut r.truncated),
            RuleResult::PowerBudget(r) => {
                trim(&mut r.not_checked, &mut excess, &mut r.truncated);
                trim(&mut r.findings, &mut excess, &mut r.truncated);
            }
            RuleResult::SupplyRange(r) => {
                trim(&mut r.not_checked, &mut excess, &mut r.truncated);
                trim(&mut r.findings, &mut excess, &mut r.truncated);
            }
        }
        run.truncated = run.result.truncated();
    }
    if excess > 0 && !report.waived.is_empty() {
        // The flag is only written once it is set, so it takes room itself.
        if !report.waived_truncated {
            excess = excess.saturating_add(br#","waived_truncated":true"#.len());
        }
        trim(&mut report.waived, &mut excess, &mut report.waived_truncated);
    }
}
