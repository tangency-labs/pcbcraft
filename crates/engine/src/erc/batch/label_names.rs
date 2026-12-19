//! Cooperative label-name conflict evaluation for [`super::ErcJob`].
//!
//! Runs only when the project has at least two distinct authored names (for
//! `case_only_names`), both a local label and a global label (for `local_global_same_name`), or
//! any global label while `lone_global_label` is not ignored for the run.
//! Every loop over project-sized collections yields through `meter.visit().await`, and all
//! working indexes live on [`LabelNamesWork`] so an interrupted or completed job retires them
//! one entry at a time without blocking interactive frames.

use super::{Contacts, Meter, observe, pin_position};
use crate::{
    Project, SheetTarget,
    erc::{Severities, label_names, net_names},
    nets::display,
    schematic::wiring::PinNumber,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Candidate {
    CaseOnly(String),
    LocalGlobal(String),
    LoneGlobal(String, usize, &'static str),
}

#[derive(Default)]
pub(super) struct LabelNamesWork {
    by_name: BTreeMap<String, Vec<net_names::Placement>>,
    folded: BTreeMap<String, Vec<String>>,
    kept: BTreeSet<(String, Candidate)>,
    current_names: Vec<net_names::NameUse>,
    findings: Vec<label_names::Finding>,
}

fn pop_name_use(names: &mut Vec<net_names::NameUse>) -> bool {
    let Some(last) = names.last_mut() else {
        return false;
    };
    if last.placements.pop().is_some() {
        if last.placements.is_empty() {
            names.pop();
        }
        return true;
    }
    names.pop();
    true
}

fn pop_finding(findings: &mut Vec<label_names::Finding>) -> bool {
    let Some(last) = findings.last_mut() else {
        return false;
    };
    if pop_name_use(&mut last.names) {
        if last.names.is_empty() {
            findings.pop();
        }
        return true;
    }
    findings.pop();
    true
}

async fn bounded_name_use(
    name: &str,
    placements: &[net_names::Placement],
    exclude_power: bool,
    truncated: &mut bool,
    meter: &Meter,
) -> net_names::NameUse {
    let mut kept = Vec::new();
    let mut total_placements = 0;
    for placement in placements {
        meter.visit().await;
        let placement = observe(placement);
        if exclude_power && placement.source == net_names::Source::Power {
            continue;
        }
        total_placements += 1;
        let pos = kept.partition_point(|other| net_names::placement_key(other) <= net_names::placement_key(placement));
        if pos < net_names::MAX_PLACEMENTS {
            if kept.len() == net_names::MAX_PLACEMENTS {
                kept.pop();
            }
            kept.insert(pos, placement.clone());
        }
    }
    *truncated |= total_placements > net_names::MAX_PLACEMENTS;
    net_names::NameUse { name: name.to_owned(), placements: kept, total_placements }
}

impl LabelNamesWork {
    pub(super) fn retire_one(&mut self) -> bool {
        if let Some(mut entry) = self.by_name.first_entry() {
            if entry.get_mut().pop().is_some() {
                if entry.get().is_empty() {
                    entry.remove();
                }
                return true;
            }
            entry.remove();
            return true;
        }
        if let Some(mut entry) = self.folded.first_entry() {
            if entry.get_mut().pop().is_some() {
                if entry.get().is_empty() {
                    entry.remove();
                }
                return true;
            }
            entry.remove();
            return true;
        }
        self.kept.pop_first().is_some() || pop_name_use(&mut self.current_names) || pop_finding(&mut self.findings)
    }

    /// Cooperatively evaluate the label-name rules, reporting lone global labels at
    /// `severities.lone_global_label` (none when ignored). Returns an empty report unless the
    /// project has two distinct authored names, or a global label together with either a local
    /// label or a non-ignored lone-label severity. Every loop over sheets, labels, symbols, names,
    /// placements and kept candidates yields through `meter.visit()` on each step.
    pub(super) async fn evaluate(
        &mut self,
        project: &Project,
        contacts: &Contacts<'_>,
        severities: Severities,
        meter: &Meter,
    ) -> label_names::Report {
        let check_global = contacts.has_global_label && (contacts.has_local_label || severities.lone_global_label.label().is_some());
        if !contacts.multiple_authored && !check_global {
            return label_names::Report::default();
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                let label = observe(label);
                if !label.style.contact() {
                    continue;
                }
                let source = if label.style.global() { net_names::Source::Global } else { net_names::Source::Local };
                let placement = net_names::Placement { source, sheet: target, object: label.object_id(), at: label.at };
                let resolved = contacts.expressions.get(target, &label.name);
                self.by_name.entry(resolved.into_owned()).or_default().push(placement);
            }
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                let symbol = observe(symbol);
                let Some(number) = symbol.definition.power_terminal() else { continue };
                let Some(index) = symbol.unit_definition().pin_index(number) else { continue };
                let Some(component) = project.components.get(&symbol.component) else { continue };
                let pin = &symbol.unit_definition().pins()[index];
                if PinNumber::new(&pin.number).is_none() {
                    continue;
                }
                let placement = net_names::Placement {
                    source: net_names::Source::Power,
                    sheet: target,
                    object: symbol.id(),
                    at: pin_position(symbol, pin.offset),
                };
                let resolved = contacts.expressions.get(target, component.value());
                self.by_name.entry(resolved.into_owned()).or_default().push(placement);
            }
        }
        for name in self.by_name.keys() {
            meter.visit().await;
            self.folded.entry(observe(name).to_lowercase()).or_default().push(name.clone());
        }
        let mut total_findings = 0;
        let mut total_errors = 0;
        for (fold, names) in &self.folded {
            meter.visit().await;
            let fold = observe(fold);
            if names.len() > 1 {
                total_findings += 1;
                let key = format!("{}/{}", label_names::CASE_ONLY, display::token(fold));
                self.kept.insert((key, Candidate::CaseOnly(fold.clone())));
                if self.kept.len() > net_names::MAX_FINDINGS {
                    self.kept.pop_last();
                }
            }
        }
        for (name, placements) in &self.by_name {
            meter.visit().await;
            let mut scope = label_names::Scope::default();
            for (index, at) in placements.iter().enumerate() {
                meter.visit().await;
                scope.visit(index, observe(at).source);
            }
            if let Some((index, severity)) = scope.lone(&severities) {
                total_findings += 1;
                total_errors += usize::from(severity == "error");
                let key = format!("{}/{}", label_names::LONE_GLOBAL, display::token(name));
                self.kept.insert((key, Candidate::LoneGlobal(name.clone(), index, severity)));
                if self.kept.len() > net_names::MAX_FINDINGS {
                    self.kept.pop_last();
                }
            }
            if scope.local && scope.global.is_some() {
                total_findings += 1;
                let key = format!("{}/{}", label_names::LOCAL_GLOBAL, display::token(name));
                self.kept.insert((key, Candidate::LocalGlobal(name.clone())));
                if self.kept.len() > net_names::MAX_FINDINGS {
                    self.kept.pop_last();
                }
            }
        }
        self.findings.reserve(self.kept.len());
        let mut truncated = total_findings > self.kept.len();
        while let Some((key, candidate)) = self.kept.pop_first() {
            meter.visit().await;
            match candidate {
                Candidate::CaseOnly(fold) => {
                    let spellings = &self.folded[&fold];
                    let total_names = spellings.len();
                    truncated |= total_names > net_names::MAX_NAMES;
                    self.current_names.reserve(total_names.min(net_names::MAX_NAMES));
                    for name in spellings.iter().take(net_names::MAX_NAMES) {
                        meter.visit().await;
                        self.current_names.push(bounded_name_use(name, &self.by_name[name], false, &mut truncated, meter).await);
                    }
                    let names = std::mem::take(&mut self.current_names);
                    meter.note_label_detail();
                    self.findings.push(label_names::Finding { key, rule: label_names::CASE_ONLY, severity: "warning", names, total_names });
                }
                Candidate::LoneGlobal(name, index, severity) => {
                    let placement = self.by_name[&name][index].clone();
                    let usage = net_names::NameUse { name, placements: vec![placement], total_placements: 1 };
                    meter.note_label_detail();
                    self.findings.push(label_names::Finding { key, rule: label_names::LONE_GLOBAL, severity, names: vec![usage], total_names: 1 });
                }
                Candidate::LocalGlobal(name) => {
                    let usage = bounded_name_use(&name, &self.by_name[&name], true, &mut truncated, meter).await;
                    meter.note_label_detail();
                    self.findings.push(label_names::Finding {
                        key,
                        rule: label_names::LOCAL_GLOBAL,
                        severity: "warning",
                        names: vec![usage],
                        total_names: 1,
                    });
                }
            }
        }
        let findings = std::mem::take(&mut self.findings);
        label_names::Report { findings, total_findings, total_errors, truncated }
    }
}
