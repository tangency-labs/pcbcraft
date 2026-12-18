//! Net name conflicts: one connected net that carries more than one authored name.
//!
//! Connectivity picks the UTF-8 bytewise smallest name (see `docs/schematic/net-labels.md`).
//! This rule reports conflicts without changing the net's name or connectivity. It counts
//! local and global text labels and definition-declared power terminals. A hierarchical
//! interface name can still win in the graph without counting as a conflict name.

use crate::{
    Project, SheetTarget,
    schematic::{Connectivity, Point, Terminal, WireEndpoint, wiring::PinNumber},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Finding rule for a net with two or more different authored names.
pub const MULTIPLE_NAMES: &str = "multiple_net_names";
/// How the connectivity graph picks the underlying name for a net's display.
pub const RESOLUTION: &str = "bytewise_smallest_name";
/// Detailed findings kept per report; the totals still count every finding.
pub(super) const MAX_FINDINGS: usize = 256;
/// Distinct names listed per finding.
pub(super) const MAX_NAMES: usize = 64;
/// Placements listed per name.
pub(super) const MAX_PLACEMENTS: usize = 16;

/// Where an authored name comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A sheet-scoped text label.
    Local,
    /// A global text label.
    Global,
    /// A power symbol's declared terminal, named by the component's Value.
    Power,
}

/// One drawing of an authored name: its sheet, object and electrical anchor.
#[derive(Clone, Debug, Serialize)]
pub struct Placement {
    pub source: Source,
    pub sheet: SheetTarget,
    /// The net label (`net-label-N`) or power symbol identity to select.
    pub object: String,
    pub at: Point,
}

/// One authored name on the net and where it is placed.
#[derive(Clone, Debug, Serialize)]
pub struct NameUse {
    pub name: String,
    pub placements: Vec<Placement>,
    pub total_placements: usize,
}

/// A net with more than one authored name. Keys use the net's qualified display name, which
/// is unique in the project, never report ordering.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// The net's qualified display name, as the Net Inspector shows it.
    pub net: String,
    /// The name connectivity chose for the net, before display qualification.
    pub resolved_name: String,
    /// The rule that chose `resolved_name`.
    pub resolution: &'static str,
    pub names: Vec<NameUse>,
    pub total_names: usize,
}

/// The net-name rule's results, in key order.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// Whether any list (findings, names or placements) omits entries its total counts.
    pub truncated: bool,
}

fn pin_position(symbol: &crate::schematic::SymbolPlacement, offset: Point) -> Point {
    let (x, y) = crate::schematic::place(offset.x_nm, offset.y_nm, symbol.turns(), symbol.is_mirrored());
    Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y }
}

/// Every authored name anchor in the project, keyed by its graph endpoint. Labels and power
/// terminals are read sheet by sheet so each placement keeps its own sheet address.
pub(super) fn authored_names(project: &Project) -> (BTreeMap<WireEndpoint, (String, Placement)>, bool) {
    let mut names = BTreeMap::new();
    let mut first: Option<String> = None;
    let mut multiple = false;
    let mut note = |name: &str| {
        if !multiple {
            match first.as_deref() {
                None => first = Some(name.to_owned()),
                Some(prev) if prev != name => multiple = true,
                Some(_) => {}
            }
        }
    };
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        for label in sheet.net_labels.iter().filter(|label| label.style.contact()) {
            let source = if label.style.global() { Source::Global } else { Source::Local };
            let placement = Placement { source, sheet: target, object: label.object_id(), at: label.at };
            let resolved = project.resolved_net_name_on_sheet(target, &label.name);
            note(&resolved);
            names.insert(WireEndpoint::NetLabel(label.id), (resolved.into_owned(), placement));
        }
        for symbol in sheet.symbols.iter() {
            let Some(number) = symbol.definition.power_terminal() else { continue };
            let Some(index) = symbol.unit_definition().pin_index(number) else { continue };
            let Some(component) = project.components.get(&symbol.component) else { continue };
            let pin = &symbol.unit_definition().pins()[index];
            let Some(pin_number) = PinNumber::new(&pin.number) else { continue };
            let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, pin_number));
            let placement = Placement { source: Source::Power, sheet: target, object: symbol.id(), at: pin_position(symbol, pin.offset) };
            let resolved = project.resolved_net_name_on_sheet(target, component.value());
            note(&resolved);
            names.insert(end, (resolved.into_owned(), placement));
        }
    }
    (names, multiple)
}

/// Report every net of `graph` whose authored names differ, sorted by key. Nets with one
/// name, or only port names, are skipped. Read-only; lists are bounded and `truncated` says
/// when any list was cut.
pub(super) fn evaluate(project: &Project) -> Report {
    let (anchors, multiple) = authored_names(project);
    if !multiple {
        return Report::default();
    }
    let graph = project.borrowed_electrical_connectivity();
    let mut kept = BTreeSet::new();
    let mut total_findings = 0;
    for index in 0..graph.nets.len() {
        // Classify the net without allocating a finding or collecting all its members.
        let mut first = None;
        for end in graph.endpoints(index) {
            let Some((name, _)) = anchors.get(&end) else { continue };
            if first.is_some_and(|first| first != name) {
                total_findings += 1;
                let (_, net) = names_for(graph, index);
                let key = format!("{MULTIPLE_NAMES}/{}", crate::nets::display::token(net));
                kept.insert((key, index));
                if kept.len() > MAX_FINDINGS {
                    kept.pop_last();
                }
                break;
            }
            first = Some(name);
        }
    }
    let mut findings = Vec::with_capacity(kept.len());
    let mut truncated = total_findings > kept.len();
    for (key, index) in kept {
        let mut counts = BTreeMap::<&str, usize>::new();
        for end in graph.endpoints(index) {
            if let Some((name, _)) = anchors.get(&end) {
                *counts.entry(name).or_default() += 1;
            }
        }
        let total_names = counts.len();
        truncated |= total_names > MAX_NAMES;
        let mut uses: BTreeMap<_, _> = counts.into_iter().take(MAX_NAMES).map(|(name, count)| (name, (count, Vec::<&Placement>::new()))).collect();
        for end in graph.endpoints(index) {
            let Some((name, placement)) = anchors.get(&end) else { continue };
            let Some((_, placements)) = uses.get_mut(name.as_str()) else { continue };
            push_bounded_placement(placements, placement);
        }
        let names = uses
            .into_iter()
            .map(|(name, (total_placements, placements))| {
                truncated |= total_placements > placements.len();
                NameUse { name: name.to_owned(), placements: placements.into_iter().cloned().collect(), total_placements }
            })
            .collect();
        let (resolved_name, net) = names_for(graph, index);
        findings.push(Finding {
            key,
            rule: MULTIPLE_NAMES,
            severity: "warning",
            net: net.to_owned(),
            resolved_name: resolved_name.to_owned(),
            resolution: RESOLUTION,
            names,
            total_names,
        });
    }
    Report { findings, total_findings, truncated }
}

/// Borrow the resolved and qualified names exactly as published by connectivity.
fn names_for(graph: &Connectivity, index: usize) -> (&str, &str) {
    let resolved = graph.net_names(index).first().map_or("", String::as_str);
    let net = graph.display_names.get(index).and_then(Option::as_deref).unwrap_or(resolved);
    (resolved, net)
}

/// Insert one placement in fixed order (source, sheet, y, x, object), keeping at most `MAX_PLACEMENTS`.
pub(super) fn push_bounded_placement<'a>(placements: &mut Vec<&'a Placement>, placement: &'a Placement) {
    let pos = placements.partition_point(|other| placement_key(other) <= placement_key(placement));
    if pos < MAX_PLACEMENTS {
        if placements.len() == MAX_PLACEMENTS {
            placements.pop();
        }
        placements.insert(pos, placement);
    }
}

/// Preserve placement order when keeping only the first few details.
pub(super) fn placement_key(at: &Placement) -> (Source, uuid::Uuid, i64, i64, &str) {
    (at.source, at.sheet.id(), at.at.y_nm, at.at.x_nm, &at.object)
}

impl Project {
    /// Report nets that carry more than one authored name, over the whole project. The
    /// display name connectivity resolved is reported with each finding and left unchanged.
    pub fn check_net_names(&self) -> Report {
        evaluate(self)
    }
}

#[cfg(test)]
mod tests;
