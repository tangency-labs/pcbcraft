//! DC orientation is independent of voltage rating and package pad order.
use super::{
    RuleResult,
    voltage_rating::{appearances, dc_potentials, decimal},
    waivers::{self, Screen},
};
use crate::{PartInstance, Project, library::parts::CapacitorPolarity, no_connect::Appearance};
use serde::Serialize;
use uuid::Uuid;

/// Stable ERC rule identifier for reversed polarized capacitors.
pub const RULE_ID: &str = "capacitor_polarity";
const MAX_LISTED: usize = 256;

/// Connected terminal, net identity, and signed DC potential for one capacitor lead.
#[derive(Clone, Debug, Serialize)]
pub struct Terminal {
    pub terminal: String,
    pub net: String,
    pub net_id: Uuid,
    pub volts: String,
}

/// One unwaived reversed polarized capacitor finding with navigable symbol appearances.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub part: String,
    pub reference: String,
    pub positive: Terminal,
    pub negative: Terminal,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// One declared polarized capacitor whose orientation could not be verified.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    pub part: String,
    pub reference: String,
    pub reason: &'static str,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Per-project capacitor-polarity ERC results, totals, and bounded detail lists.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_findings: usize,
    pub findings: Vec<Finding>,
    pub total_not_checked: usize,
    pub not_checked: Vec<NotChecked>,
    pub truncated: bool,
}

// Count actual probes, including those made by the synchronous evaluator, independently of the meter.
#[cfg(test)]
thread_local! { pub(super) static ROLE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Return two-terminal polarity roles (`Some(Some([+, -]))`), unknown/ineligible polarized roles
/// (`Some(None)`), or `None` for non-polarized parts.
fn roles(part: &PartInstance) -> Option<Option<[&str; 2]>> {
    #[cfg(test)]
    ROLE_PROBES.set(ROLE_PROBES.get() + 1);
    if part.definition.bundled_polarized_capacitor() {
        return Some((part.definition.pins().len() == 2).then_some(["1", "2"]));
    }
    match part.part.as_ref()?.resolved.definition.capacitor_polarity.as_ref()? {
        CapacitorPolarity::Unknown {} => Some(None),
        CapacitorPolarity::Terminals { positive, negative } => Some((part.definition.pins().len() == 2).then_some([positive, negative])),
    }
}

/// Unknown roles also require evaluation so they appear in `not_checked`.
pub(super) fn is_polarized(part: &PartInstance) -> bool {
    roles(part).is_some()
}

pub(super) fn empty_report(project: &Project, revision: u64) -> Report {
    Report { project: project.id(), revision, total_findings: 0, findings: vec![], total_not_checked: 0, not_checked: vec![], truncated: false }
}

/// Evaluate declared polarized capacitors against signed DC potentials at their first shared
/// reference (Earth or a common floating net). Parts with unknown roles, disconnected or ambiguous
/// terminals, missing DC declarations, peak AC steps, circular references, or no shared reference
/// are recorded in `not_checked` rather than passing. Reversed findings are screened through
/// `screen` before counting, and both detail lists are capped at `MAX_LISTED` while totals count
/// every item.
pub(super) fn evaluate(project: &Project, revision: u64, screen: &mut Screen) -> RuleResult {
    let mut report = empty_report(project, revision);
    let mut parts = project.components().filter_map(|part| Some((part, roles(part)?))).peekable();
    if parts.peek().is_none() {
        return RuleResult::CapacitorPolarity(report);
    }
    let graph = project.borrowed_electrical_connectivity();
    let persistent = project.persistent_terminal_nets();
    // Decoupling banks often repeat the same pair of rails. Follow that pair only once.
    let mut potentials = std::collections::HashMap::new();
    for (part, roles) in parts {
        let mut compare = || {
            let [positive, negative] = roles.ok_or("unknown terminal roles")?;
            let connect = |id: &str| {
                if part.definition.pin_index(id).is_none() || positive == negative {
                    return Err("missing or ambiguous terminal roles");
                }
                let mut connected = project.component_terminals(part.ordinal, id).filter_map(|terminal| graph.net_index_for(terminal));
                let net = connected.next().ok_or("unconnected terminal")?;
                if connected.any(|other| other != net) {
                    return Err("ambiguous terminal connectivity");
                }
                let registry = persistent.as_ref().map_err(|_| "unresolved net registry")?;
                let key = *registry.get(&(part.ordinal, id.to_owned())).ok_or("missing persistent net or DC declaration")?;
                Ok((net, key))
            };
            let [(p, a), (n, b)] = [connect(positive)?, connect(negative)?];
            let [plus, minus] = (*potentials.entry([a, b]).or_insert_with(|| dc_potentials(project, [a, b])))?;
            if plus >= minus {
                return Ok::<_, &'static str>(None);
            }
            let positive = Terminal { terminal: positive.into(), net: graph.net_name(p), net_id: a, volts: decimal(plus) };
            let negative = Terminal { terminal: negative.into(), net: graph.net_name(n), net_id: b, volts: decimal(minus) };
            Ok(Some((positive, negative)))
        };
        let reference = part.reference();
        match compare() {
            Ok(None) => {}
            Err(reason) => {
                report.total_not_checked += 1;
                if report.not_checked.len() < MAX_LISTED {
                    report.not_checked.push(NotChecked {
                        part: part.id(),
                        reference: reference.into(),
                        reason,
                        message: format!("{reference} polarity not checked: {reason}"),
                        appearances: appearances(project, part.ordinal),
                    });
                }
            }
            Ok(Some((positive, negative))) => {
                let key = format!("{RULE_ID}/{}", part.id());
                let circuit =
                    || [&positive, &negative].into_iter().flat_map(|t| [t.terminal.clone(), t.net_id.to_string(), t.volts.clone()]).collect();
                let finding = || Finding {
                    key: key.clone(),
                    rule: RULE_ID,
                    severity: "error",
                    part: part.id(),
                    reference: reference.into(),
                    positive: positive.clone(),
                    negative: negative.clone(),
                    message: format!(
                        "{reference} reversed: + on {} ({} V), − on {} ({} V). Swap the connections.",
                        positive.net, positive.volts, negative.net, negative.volts
                    ),
                    appearances: appearances(project, part.ordinal),
                };
                if !screen.covers(&key, None, circuit, || waivers::Finding::CapacitorPolarity(finding())) {
                    report.total_findings += 1;
                    if report.findings.len() < MAX_LISTED {
                        report.findings.push(finding());
                    }
                }
            }
        }
    }
    report.truncated = report.findings.len() < report.total_findings || report.not_checked.len() < report.total_not_checked;
    RuleResult::CapacitorPolarity(report)
}
