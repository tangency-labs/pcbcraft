//! Nets that carry more than one authored name (`multiple_net_names`).
//!
//! Power symbols, global labels and local labels give a net its name. When anchors with different
//! names end up on one resolved net, every name but one is lost in the netlist, so the check reports
//! the net once with all the names involved and the anchors that bring them.
//!
//! Power symbols and global labels name the net project-wide, so two different global names on one
//! resolved net always conflict, whichever sheet or shared pin of a multi-unit part joins them. A
//! local label names the net only on its own sheet: it conflicts with the other names that its own
//! sheet's wiring connects to it, but not with a name another sheet gives the net through a
//! hierarchical connection. Hierarchical labels and sheet pins are interfaces between sheets, not
//! names of the net, so they never take part.
//!
//! A finding is an error when two different power symbol names meet, such as +3V3 and +5V, and a
//! warning otherwise. The check is read-only.

use super::waivers::{self, Screen};
use crate::{
    Project, SheetTarget,
    schematic::{Connectivity, Point, WireEndpoint, symbol_id},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Stable machine rule identity for the multiple-net-names check.
pub const RULE_ID: &str = "multiple_net_names";
/// Stable machine name for the primary alias selection rule among authored names.
///
/// Display naming applies project-wide qualification (`<path>::<primary>`, and `~<digest>` when
/// equal paths also collide) after this rule picks the primary alias.
pub const RESOLUTION_RULE: &str = "bytewise_smallest_name";
/// Maximum number of detailed findings kept in one report; totals remain exact.
pub const MAX_FINDINGS: usize = 256;
/// Maximum number of anchors listed per finding, bounding report size on heavily named nets.
pub const MAX_ANCHORS_PER_FINDING: usize = 64;

/// What kind of authored anchor gives a net one of its names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorKind {
    /// A power symbol, named by its value. Its name is project-wide.
    Power,
    /// A global label. Its name is project-wide.
    GlobalLabel,
    /// A local label. Its name only connects on its own sheet.
    LocalLabel,
}

impl AnchorKind {
    /// Whether the name connects on every sheet rather than only on its own.
    const fn global(self) -> bool {
        !matches!(self, Self::LocalLabel)
    }
}

/// One anchor that gives the net a name, with the place to show it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Anchor {
    pub kind: AnchorKind,
    /// The name as it connects, after project variables are resolved.
    pub name: String,
    pub sheet: SheetTarget,
    /// The power symbol (`symbol-N`) or the label (`net-label-N`) that carries the name.
    pub object: String,
    pub at: Point,
}

/// One finding per resolved net that carries more than one name.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    /// `error` when two power symbol names meet, otherwise `warning`.
    pub severity: &'static str,
    pub net_id: Option<uuid::Uuid>,
    /// The resolved display name the netlist uses for this net: the primary alias chosen by
    /// [`Self::resolution`], qualified with `<path>::<primary>` (and `~<digest>` if equal paths
    /// also collide) when another net in the project shares that primary name.
    pub net_name: String,
    /// Machine name of the primary alias selection rule (UTF-8 bytewise smallest authored name),
    /// applied before any project-wide display qualification on [`Self::net_name`].
    pub resolution: &'static str,
    /// The conflicting names, sorted.
    pub names: Vec<String>,
    /// The power symbol names among them, sorted.
    pub power_names: Vec<String>,
    /// The anchors that bring the conflicting names, by name, sheet and object.
    pub anchors: Vec<Anchor>,
    pub total_anchors: usize,
    pub anchors_truncated: bool,
    /// Every power, global and local name on the net, sorted, including names that do not
    /// conflict. The waiver fingerprint uses these, so a waiver goes stale when any name joins
    /// or leaves the net. Hierarchical interface names are not included.
    #[serde(skip)]
    pub(crate) all_names: Vec<String>,
}

/// Snapshot-qualified multiple-net-names report with exact totals and bounded detail lists.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub total_errors: usize,
    pub truncated: bool,
}

/// An anchor on a candidate net, with what orders it and the sheet-local group it names.
struct Placed {
    anchor: Anchor,
    /// The sheet's position in project order.
    sheet: usize,
    /// The symbol ordinal or label ID behind [`Anchor::object`], which orders anchors by number.
    ordinal: u64,
    /// The anchor's group in its own sheet's wiring alone, if it has one.
    local_group: Option<usize>,
}

/// Evaluate the multiple-net-names rule over hierarchy-resolved connectivity without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let report = |findings: Vec<Finding>, total_findings: usize, total_errors: usize| Report {
        project: project.id(),
        revision,
        findings,
        total_findings,
        total_errors,
        truncated: total_findings > MAX_FINDINGS,
    };
    let graph = project.borrowed_electrical_connectivity();
    // Only a net that already resolves to more than one name can conflict.
    let candidates: BTreeSet<usize> = (0..graph.nets.len()).filter(|&net| graph.net_names(net).len() > 1).collect();
    if candidates.is_empty() {
        return report(Vec::new(), 0, 0);
    }
    let by_net = anchors(project, graph, &candidates);
    let net_ids = project.persistent_net_ids().unwrap_or_default();
    let mut findings: Vec<Finding> =
        by_net.into_iter().filter_map(|(net, placed)| conflict(graph, net, net_ids.get(net).copied().flatten(), placed)).collect();
    findings.sort_by(report_order);
    findings.retain(|finding| {
        let circuit = || waivers::counted(&finding.all_names, finding.power_names.clone());
        !screen.covers(&finding.key, None, circuit, || waivers::Finding::MultipleNetNames(finding.clone()))
    });
    let total_findings = findings.len();
    let total_errors = findings.iter().filter(|finding| finding.severity == "error").count();
    findings.truncate(MAX_FINDINGS);
    report(findings, total_findings, total_errors)
}

/// The report order: errors first, so the bounded detail list keeps them, then by names and key.
fn report_order(a: &Finding, b: &Finding) -> std::cmp::Ordering {
    (a.severity != "error", &a.names, &a.key).cmp(&(b.severity != "error", &b.names, &b.key))
}

/// Every power symbol, global label and local label on a candidate net, grouped by net. Hierarchical
/// labels are left out. A sheet's own wiring is only resolved when one of its anchors is on a
/// candidate net.
fn anchors(project: &Project, graph: &Connectivity, candidates: &BTreeSet<usize>) -> BTreeMap<usize, Vec<Placed>> {
    let mut by_net: BTreeMap<usize, Vec<Placed>> = BTreeMap::new();
    for (sheet_index, info) in project.sheets().enumerate() {
        let Some(view) = project.for_sheet(info.target) else { continue };
        let mut local: Option<Connectivity> = None;
        for (end, name, at, global) in view.wire_markers() {
            let (kind, ordinal, object) = match end {
                WireEndpoint::Terminal(terminal) => (AnchorKind::Power, terminal.symbol, symbol_id(terminal.symbol)),
                WireEndpoint::NetLabel(id) if global => (AnchorKind::GlobalLabel, id, format!("net-label-{id}")),
                WireEndpoint::NetLabel(id) => (AnchorKind::LocalLabel, id, format!("net-label-{id}")),
                _ => continue,
            };
            let Some(net) = graph.overview_net_index(end).filter(|net| candidates.contains(net)) else { continue };
            let local_group = local.get_or_insert_with(|| view.sheet_local_named_connectivity()).overview_net_index(end);
            let anchor = Anchor { kind, name: view.resolved_net_name(name).into_owned(), sheet: info.target, object, at };
            by_net.entry(net).or_default().push(Placed { anchor, sheet: sheet_index, ordinal, local_group });
        }
    }
    by_net
}

/// The finding for one net, or `None` when its names do not conflict. Different global names
/// always conflict; names otherwise conflict only within one sheet-local group.
fn conflict(graph: &Connectivity, net: usize, net_id: Option<uuid::Uuid>, mut placed: Vec<Placed>) -> Option<Finding> {
    let all_names: Vec<String> = placed.iter().map(|item| item.anchor.name.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let globals: BTreeSet<&str> = placed.iter().filter(|item| item.anchor.kind.global()).map(|item| item.anchor.name.as_str()).collect();
    let mut involved = vec![false; placed.len()];
    if globals.len() > 1 {
        for (flag, item) in involved.iter_mut().zip(&placed) {
            *flag |= item.anchor.kind.global();
        }
    }
    let mut scopes: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (index, item) in placed.iter().enumerate() {
        if let Some(group) = item.local_group {
            scopes.entry((item.sheet, group)).or_default().push(index);
        }
    }
    for members in scopes.values() {
        let names: BTreeSet<&str> = members.iter().map(|&index| placed[index].anchor.name.as_str()).collect();
        if names.len() > 1 {
            for &index in members {
                involved[index] = true;
            }
        }
    }
    let mut kept = involved.into_iter();
    placed.retain(|_| kept.next().unwrap_or(false));
    if placed.is_empty() {
        return None;
    }
    placed.sort_by(|a, b| (&a.anchor.name, a.sheet, a.anchor.kind, a.ordinal).cmp(&(&b.anchor.name, b.sheet, b.anchor.kind, b.ordinal)));
    let names: Vec<String> = placed.iter().map(|item| item.anchor.name.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let power_names: Vec<String> = placed
        .iter()
        .filter(|item| item.anchor.kind == AnchorKind::Power)
        .map(|item| item.anchor.name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let key = match net_id {
        Some(id) => format!("{RULE_ID}/net/{id}"),
        // Without a persistent net, the oldest anchor of the first sheet stands for the net, so a
        // name added later keeps the key and only changes the circuit.
        None => {
            let first = placed.iter().min_by_key(|item| (item.sheet, item.anchor.kind, item.ordinal))?;
            format!("{RULE_ID}/{}/{}", first.anchor.sheet.id(), first.anchor.object)
        }
    };
    let total_anchors = placed.len();
    let anchors = placed.into_iter().take(MAX_ANCHORS_PER_FINDING).map(|item| item.anchor).collect();
    Some(Finding {
        key,
        rule: RULE_ID,
        severity: if power_names.len() > 1 { "error" } else { "warning" },
        net_id,
        net_name: graph.net_name(net),
        resolution: RESOLUTION_RULE,
        names,
        power_names,
        anchors,
        total_anchors,
        anchors_truncated: total_anchors > MAX_ANCHORS_PER_FINDING,
        all_names,
    })
}

impl Project {
    /// Evaluate the multiple-net-names ERC rule on this snapshot without modifying project state.
    pub fn check_multiple_net_names(&self, revision: u64) -> Report {
        check(self, revision)
    }
}

#[cfg(test)]
mod tests;
