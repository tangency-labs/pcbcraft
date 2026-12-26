//! Cooperative evaluation. The future retains loop cursors across editor polls; only `step`
//! drives it. The graph and name passes meter individual visits; the registry evaluators
//! for authored waivers, voltage ratings and capacitor polarity use a separate poll per synchronous call.
mod buses;
mod drivers;
mod expressions;
mod label_names;
mod net_names;

use super::*;
use crate::schematic::{Point, WireEndpoint, wiring::PinNumber};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, poll_fn},
    pin::Pin,
    sync::atomic::AtomicUsize,
    task::{Context, Poll, Waker},
};

#[derive(Default)]
pub(super) struct Meter {
    left: AtomicUsize,
    stage: AtomicUsize,
    pins: AtomicUsize,
    name_details: AtomicUsize,
    label_details: AtomicUsize,
    discard: AtomicBool,
}
impl Meter {
    pub(super) async fn visit(&self) {
        poll_fn(|_| {
            let left = self.left.load(Ordering::Relaxed);
            if left == 0 {
                Poll::Pending
            } else {
                self.left.store(left - 1, Ordering::Relaxed);
                Poll::Ready(())
            }
        })
        .await
    }
    async fn pin(&self) {
        self.visit().await;
        self.pins.fetch_add(1, Ordering::Relaxed);
    }
    fn note_label_detail(&self) {
        self.label_details.fetch_add(1, Ordering::Relaxed);
    }
    fn note_name_detail(&self) {
        self.name_details.fetch_add(1, Ordering::Relaxed);
    }
}

type Evaluation = Pin<Box<dyn Future<Output = Option<Report>> + Send>>;

/// An explicitly polled computation on one immutable snapshot. On interactive threads use
/// `discard` followed by `step` to release partial indexes without blocking on their teardown.
pub struct ErcJob {
    source: ErcSource,
    meter: Arc<Meter>,
    evaluation: Option<Evaluation>,
    report: Option<Report>,
}
impl ErcJob {
    pub(super) fn new(source: ErcSource) -> Self {
        let meter = Arc::new(Meter::default());
        let evaluation = Box::pin(evaluate(source.snapshot.clone(), source.revision, source.severities, meter.clone()));
        Self { source, meter, evaluation: Some(evaluation), report: None }
    }
    pub fn source(&self) -> &ErcSource {
        &self.source
    }
    /// Placed and logical pins visited in project order, including cold contact preparation.
    pub fn pin_visits(&self) -> usize {
        self.meter.pins.load(Ordering::Relaxed)
    }
    /// Retained net-name conflict findings whose detail payloads were constructed.
    pub fn name_details_built(&self) -> usize {
        self.meter.name_details.load(Ordering::Relaxed)
    }
    /// Retained label-name conflict findings whose detail payloads were constructed.
    pub fn label_details_built(&self) -> usize {
        self.meter.label_details.load(Ordering::Relaxed)
    }
    pub fn progress(&self) -> ErcProgress {
        let completed = self.meter.stage.load(Ordering::Relaxed);
        let stage = match completed {
            0 => "Indexing contacts",
            1 => "Indexing placed pins",
            n if n == RULES.len() + 2 => "Releasing check indexes",
            n => RULES.get(n - 2).map_or("Done", |r| r.title),
        };
        ErcProgress { revision: self.source.revision, stage, completed, total: 3 + RULES.len() }
    }
    /// Allow `budget.max(1)` metered visits. Fingerprint checks for waived rules, voltage
    /// ratings, capacitor polarity evaluation and final reply sizing are synchronous stages,
    /// not per-record or time bounds.
    pub fn step(&mut self, budget: usize) -> bool {
        let Some(future) = self.evaluation.as_mut() else { return true };
        self.meter.left.store(budget.max(1), Ordering::Relaxed);
        match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Pending => false,
            Poll::Ready(report) => {
                self.report = report;
                self.evaluation = None;
                true
            }
        }
    }
    /// Stop evaluating immediately. Keep stepping to retire partial indexes in bounded batches;
    /// a discarded job never yields a report, even if evaluation already reached cleanup.
    pub fn discard(&mut self) {
        self.meter.discard.store(true, Ordering::Relaxed);
        if let Some(report) = self.report.take() {
            self.evaluation = Some(Box::pin(retire_rules(report.rules, self.meter.clone())));
        }
    }
    pub fn run_cancellable(mut self, cancelled: &AtomicBool) -> Option<Report> {
        while !cancelled.load(Ordering::Relaxed) {
            if self.step(256) {
                return (!cancelled.load(Ordering::Relaxed)).then(|| self.take_report()).flatten();
            }
        }
        None
    }
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

// Independent of the allowance: instrument the collection items as the kernels consume
// them. The allowance-one regression checks deltas for setup, indexing and both rules.
#[cfg(test)]
thread_local! { pub(super) static OBSERVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[inline]
fn observe<T>(item: T) -> T {
    #[cfg(test)]
    OBSERVED.set(OBSERVED.get() + 1);
    item
}

type PinId = (u64, PinNumber);
type Position = (usize, i64, i64);
fn position(sheet: usize, point: Point) -> Position {
    (sheet, point.x_nm, point.y_nm)
}
pub(super) fn pin_position(symbol: &crate::schematic::SymbolPlacement, offset: Point) -> Point {
    let (x, y) = crate::schematic::place(offset.x_nm, offset.y_nm, symbol.turns(), symbol.is_mirrored());
    Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y }
}

/// These two rules ask only whether a logical pin is on any net, and whether that net has
/// a wire terminal or name. A wire at the pin or a named anchor at its position sets both.
/// The only remaining way out of the pin is a shared contact within a v7 unit. Propagate
/// the two bits across those contacts, keying by logical pin so repeated units are aliases,
/// not evidence of connection. No full inspector graph, display names or route scans needed.
#[derive(Default)]
struct Contacts<'a> {
    expressions: expressions::Expressions<'a>,
    sheets: BTreeMap<uuid::Uuid, usize>,
    local: BTreeMap<(i64, i64), PinId>,
    by_number: BTreeMap<&'a str, &'a crate::schematic::PinDefinition>,
    parent: BTreeMap<PinId, PinId>,
    size: BTreeMap<PinId, usize>,
    shared: BTreeSet<PinId>,
    wired: BTreeSet<PinId>,
    named: BTreeSet<Position>,
    bus_entry_ends: BTreeSet<Position>,
    wire_ends: BTreeMap<(usize, u64), (usize, u64)>,
    first_authored: Option<std::borrow::Cow<'a, str>>,
    multiple_authored: bool,
    has_local_label: bool,
    has_global_label: bool,
}
impl<'a> Contacts<'a> {
    fn note_authored(&mut self, name: std::borrow::Cow<'a, str>) {
        if !self.multiple_authored {
            match self.first_authored.as_deref() {
                None => self.first_authored = Some(name),
                Some(first) if first != name.as_ref() => self.multiple_authored = true,
                Some(_) => {}
            }
        }
    }
    fn root(&self, mut pin: PinId) -> PinId {
        while let Some(&next) = self.parent.get(&pin) {
            pin = next;
        }
        pin
    }
    fn join(&mut self, a: PinId, b: PinId) {
        self.shared.extend([a, b]);
        let (mut a, mut b) = (self.root(a), self.root(b));
        if a == b {
            return;
        }
        if self.size.get(&a).unwrap_or(&1) < self.size.get(&b).unwrap_or(&1) {
            std::mem::swap(&mut a, &mut b);
        }
        let size = self.size.remove(&b).unwrap_or(1);
        *self.size.entry(a).or_insert(1) += size;
        self.parent.insert(b, a);
    }
    async fn build(&mut self, project: &'a Project, index: &mut no_connect::PinConnectivity, meter: &Meter) {
        for (si, sheet) in project.sheets.iter().enumerate() {
            meter.visit().await;
            let sheet_target = crate::SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            self.sheets.insert(observe(sheet.sheet_id), si);
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                if label.style.contact() {
                    self.has_global_label |= label.style.global();
                    self.has_local_label |= !label.style.global();
                    self.named.insert(position(si, label.at));
                    let name = self.expressions.resolve(project, sheet_target, &label.name, meter).await;
                    self.note_authored(name);
                }
            }
            for label in sheet.labels.iter() {
                meter.visit().await;
                self.named.insert(position(si, label.at));
                self.expressions.resolve(project, sheet_target, &observe(label).name, meter).await;
            }
            for (i, symbol) in sheet.symbols.iter().enumerate() {
                meter.visit().await;
                index.locate(observe(symbol.ordinal), si, i);
                for pin in symbol.unit_definition().pins() {
                    meter.pin().await;
                    let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                    if symbol.definition.power_terminal() == Some(pin.number.as_str()) {
                        self.named.insert(position(si, pin_position(symbol, pin.offset)));
                        if let Some(component) = project.components.get(&symbol.component) {
                            let name = self.expressions.resolve(project, sheet_target, component.value(), meter).await;
                            self.note_authored(name);
                        }
                    }
                    if symbol.definition.format_version >= 7
                        && let Some(previous) = self.local.insert((pin.offset.x_nm, pin.offset.y_nm), (symbol.component, number))
                    {
                        self.join(previous, (symbol.component, number));
                    }
                }
                while !self.local.is_empty() {
                    meter.visit().await;
                    let _ = self.local.pop_first();
                }
            }
        }
        for (si, sheet) in project.sheets.iter().enumerate() {
            meter.visit().await;
            for wire in sheet.wires.iter() {
                for end in wire.endpoints() {
                    meter.visit().await;
                    match observe(end) {
                        WireEndpoint::Junction(id) => self.wire_ends.entry((si, id)).or_insert((0, wire.ordinal())).0 += 1,
                        WireEndpoint::Terminal(t) => {
                            if let Some((s, i)) = index.location(t.symbol)
                                && let Some(n) = PinNumber::new(t.number())
                            {
                                self.wired.insert(self.root((project.sheets[s].symbols[i].component, n)));
                            }
                        }
                        _ => {}
                    }
                }
            }
            // A named anchor may sit on any appearance, including a different unit of a
            // shared pin. Collect all such seeds before reading any group's final bits.
            if !self.named.is_empty() {
                for symbol in sheet.symbols.iter() {
                    meter.visit().await;
                    for pin in symbol.unit_definition().pins() {
                        meter.pin().await;
                        if self.named.contains(&position(si, pin_position(symbol, observe(pin).offset)))
                            && let Some(n) = PinNumber::new(&pin.number)
                        {
                            self.wired.insert(self.root((symbol.component, n)));
                        }
                    }
                }
            }
        }
        meter.stage.store(1, Ordering::Relaxed);
        for ((component, _), &id) in project.units.iter() {
            meter.visit().await;
            let Some((s, i)) = index.location(id) else { continue };
            for (p, pin) in project.sheets[s].symbols[i].unit_definition().pins().iter().enumerate() {
                meter.pin().await;
                let Some(n) = PinNumber::new(&pin.number) else { continue };
                let key = (*component, n);
                let wired = self.wired.contains(&self.root(key));
                index.locate_pin(*component, n, id, observe(p), wired || self.shared.contains(&key), wired);
            }
        }
    }
    async fn wire_findings(&mut self, project: &Project, report: &mut no_connect::Report, meter: &Meter) {
        for (si, sheet) in project.sheets.iter().enumerate() {
            meter.visit().await;
            let target = crate::SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            for label in sheet.labels.iter() {
                meter.visit().await;
                self.named.insert(position(si, label.at));
            }
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                if let Some(&ci) = self.sheets.get(&block.child) {
                    meter.visit().await;
                    let child = observe(&project.sheets[ci]);
                    use crate::schematic::GRID_NM;
                    let authored = block.size.unwrap_or(Point { x_nm: 16 * GRID_NM, y_nm: 10 * GRID_NM });
                    let mut size = Point { x_nm: authored.x_nm.max(8 * GRID_NM), y_nm: authored.y_nm.max(6 * GRID_NM) };
                    for label in child.labels.iter() {
                        meter.visit().await;
                        label.grow_parent_size(&mut size);
                    }
                    for label in child.labels.iter() {
                        meter.visit().await;
                        self.named.insert(position(si, label.parent_appearance(block.at, size).at));
                    }
                }
            }
            for entry in sheet.bus_entries.iter() {
                meter.visit().await;
                let end = position(si, observe(entry).wire_end());
                self.named.insert(end);
                self.bus_entry_ends.insert(end);
            }
            for (&id, &at) in sheet.junctions.iter() {
                meter.visit().await;
                let Some(&(degree, owner)) = self.wire_ends.get(&(si, observe(id))) else { continue };
                let marked = sheet.no_connect_ends.contains(&id);
                let free = degree == 1;
                let free_end = free && !self.bus_entry_ends.contains(&position(si, at));
                if marked || (free && !self.named.contains(&position(si, at))) {
                    report.wire_end(id, marked, free_end, no_connect::WireAppearance { sheet: target, wire: format!("wire-{owner}"), at });
                }
            }
        }
        report.truncated = report.total_findings > report.findings.len() + report.wire_findings.len()
            || report.total_markers > report.markers.len() + report.wire_markers.len();
    }
}

#[derive(Default)]
struct HierarchyPairingWork {
    parented: BTreeSet<uuid::Uuid>,
    kept: BTreeMap<String, hierarchy_pairing::Finding>,
    findings: Vec<hierarchy_pairing::Finding>,
}
impl HierarchyPairingWork {
    fn retire_one(&mut self) -> bool {
        self.parented.pop_first().is_some() || self.kept.pop_first().is_some() || self.findings.pop().is_some()
    }
    async fn evaluate(&mut self, project: &Project, revision: u64, meter: &Meter) -> hierarchy_pairing::Report {
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                self.parented.insert(observe(block).child);
            }
        }
        let mut total_findings = 0;
        for own in project.sheets.iter() {
            meter.visit().await;
            let own = observe(own);
            if own.labels.is_empty() || self.parented.contains(&own.sheet_id) {
                continue;
            }
            let sheet = crate::SheetTarget { project: project.id(), sheet: own.sheet_id };
            let sheet_ref = Arc::new(hierarchy_pairing::SheetRef { sheet, name: own.sheet_name.clone(), path: own.sheet_name.clone() });
            for label in own.labels.iter() {
                meter.visit().await;
                let label = observe(label);
                let label_id = format!("label-{}", label.id);
                let key = format!("{}/{}/{label_id}", hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL, own.sheet_id);
                total_findings += 1;
                let finding = hierarchy_pairing::Finding {
                    key: key.clone(),
                    rule: hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL,
                    severity: "error",
                    name: label.name.clone(),
                    direction: label.direction,
                    child: hierarchy_pairing::ChildSide { sheet: Arc::clone(&sheet_ref), label: label_id, at: label.at },
                    appearance: hierarchy_pairing::Appearance { sheet, at: label.at },
                };
                self.kept.insert(key, finding);
                if self.kept.len() > hierarchy_pairing::MAX_FINDINGS {
                    self.kept.pop_last();
                }
            }
        }
        let truncated = total_findings > self.kept.len();
        while let Some((_, finding)) = self.kept.pop_first() {
            meter.visit().await;
            self.findings.push(observe(finding));
        }
        hierarchy_pairing::Report { project: project.id(), revision, findings: std::mem::take(&mut self.findings), total_findings, truncated }
    }
}

#[derive(Default)]
pub(super) struct Scratch<'a> {
    local: net_names::NetNamesWork,
    index: no_connect::PinConnectivity,
    contacts: Contacts<'a>,
    bus_work: buses::BusWork,
    hierarchy_pairing_work: HierarchyPairingWork,
    net_names_work: net_names::NetNamesWork,
    label_names_work: label_names::LabelNamesWork,
    drivers: drivers::Drivers,
}
impl Scratch<'_> {
    pub(super) fn net(&self, end: WireEndpoint) -> Option<usize> {
        self.net_names_work.net_of(end)
    }
    pub(super) fn local_net(&self, end: WireEndpoint) -> Option<usize> {
        self.local.net_of(end)
    }
    pub(super) fn name(&self, net: usize) -> &str {
        self.net_names_work.display_names[net].as_deref().unwrap_or("Unconnected")
    }
    pub(super) fn anchors(&self, net: usize) -> &BTreeSet<crate::nets::Anchor> {
        &self.net_names_work.networks[net].anchors
    }
    pub(super) fn sheet(&self, id: uuid::Uuid) -> Option<usize> {
        self.contacts.sheets.get(&id).copied()
    }
    fn retire_one(&mut self) -> bool {
        self.index.retire_one()
            || self.contacts.expressions.retire_one()
            || self.contacts.sheets.pop_first().is_some()
            || self.contacts.local.pop_first().is_some()
            || self.contacts.by_number.pop_first().is_some()
            || self.contacts.parent.pop_first().is_some()
            || self.contacts.size.pop_first().is_some()
            || self.contacts.shared.pop_first().is_some()
            || self.contacts.wired.pop_first().is_some()
            || self.contacts.named.pop_first().is_some()
            || self.contacts.bus_entry_ends.pop_first().is_some()
            || self.contacts.wire_ends.pop_first().is_some()
            || self.bus_work.retire_one()
            || self.hierarchy_pairing_work.retire_one()
            || self.local.retire_one()
            || self.drivers.retire_one()
            || self.net_names_work.retire_one()
            || self.label_names_work.retire_one()
    }
}

// Waivers are evaluated before truncation by the authoritative registry evaluator. Keep
// unrelated rules on their resumable paths, even when a different finding has been waived.
fn needs_screen(kind: RuleKind, project: &Project) -> bool {
    project.erc_waivers().iter().any(|waiver| {
        let Some((prefix, _)) = waiver.finding.key.split_once('/') else { return false };
        match kind {
            RuleKind::NoConnect => prefix.starts_with("no_connect_") || matches!(prefix, "unconnected_pin" | "dangling_wire"),
            RuleKind::Bus => prefix.starts_with("bus_"),
            RuleKind::HierarchyPairing => prefix == hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL,
            RuleKind::UndrivenInput => prefix == undriven_input::RULE_ID,
            RuleKind::MultiplyDriven => prefix == multiply_driven::RULE_ID,
            RuleKind::PinConflict => prefix == pin_conflict::RULE_ID,
            // Ratings and polarity always screen when applicable. Without eligible parts a
            // polarity waiver stays open and Screen::finish reports it as stale.
            RuleKind::VoltageRating | RuleKind::CapacitorPolarity | RuleKind::ConnectedPin | RuleKind::NetNames | RuleKind::LabelNames => false,
        }
    })
}

/// Build the shared contact index, then run every registered rule cooperatively in registry
/// order, pushing one result per rule into `rules`. `severities` reaches only the label-name
/// rule. Meter project walks here and isolate synchronous registry calls in their own polls.
#[allow(clippy::too_many_arguments)]
async fn collect<'a>(
    project: &'a Project,
    revision: u64,
    severities: Severities,
    meter: &Meter,
    scratch: &mut Scratch<'a>,
    rules: &mut Vec<RuleRun>,
    screen: &mut Screen<'_>,
    conflicts: &mut pin_conflict::cooperative::Work,
) {
    scratch.contacts.build(project, &mut scratch.index, meter).await;
    // Both paths through the first rule already visit each component to index its pins.
    // Detect polarity there so the later rule needs no project scan to decide whether to run.
    let mut has_polarized = false;
    for (i, rule) in RULES.iter().enumerate() {
        meter.stage.store(2 + i, Ordering::Relaxed);
        let result = match rule.kind {
            kind if needs_screen(kind, project)
                || (matches!(kind, RuleKind::VoltageRating) && !project.rating_rules.is_empty())
                || (matches!(kind, RuleKind::CapacitorPolarity) && has_polarized) =>
            {
                if matches!(kind, RuleKind::NoConnect) {
                    // The usual no-connect pass also prepares the driver index.
                    for part in project.components.values() {
                        meter.visit().await;
                        has_polarized |= capacitor_polarity::is_polarized(part);
                        for (order, pin) in part.definition.pins().iter().enumerate() {
                            meter.pin().await;
                            scratch.drivers.index(part.ordinal, order, &pin.number, project.effective_pin(part, pin).1);
                        }
                    }
                }
                meter.left.store(0, Ordering::Relaxed);
                meter.visit().await;
                let result = rule.screened_with(project, revision, screen, &severities);
                meter.left.store(0, Ordering::Relaxed);
                result
            }
            RuleKind::VoltageRating => rule.screened(project, revision, screen),
            RuleKind::CapacitorPolarity => RuleResult::CapacitorPolarity(capacitor_polarity::empty_report(project, revision)),
            RuleKind::PinConflict => {
                let mut hierarchy = false;
                for sheet in project.sheets.iter() {
                    meter.visit().await;
                    hierarchy |= !sheet.labels.is_empty();
                }
                if hierarchy || !scratch.contacts.wired.is_empty() || !scratch.contacts.shared.is_empty() {
                    scratch.net_names_work.ensure_graph(project, &scratch.contacts, meter).await;
                    scratch.net_names_work.assign_display_names(project, &scratch.contacts, meter).await;
                }
                if hierarchy {
                    scratch.local.build_local(project, &scratch.contacts, meter).await;
                }
                RuleResult::PinConflictCheck(conflicts.evaluate(project, revision, scratch, meter).await)
            }
            RuleKind::NoConnect => {
                let mut report = project.empty_no_connect_report(revision);
                for part in project.components.values() {
                    meter.visit().await;
                    has_polarized |= capacitor_polarity::is_polarized(part);
                    if !part.no_connects.is_empty() {
                        for pin in part.definition.pins() {
                            meter.pin().await;
                            scratch.contacts.by_number.insert(pin.number.as_str(), observe(pin));
                        }
                        for (token, &expected) in &part.no_connects {
                            meter.visit().await;
                            let pin = scratch.contacts.by_number.get(token.as_str()).copied();
                            project.check_marker(part, &scratch.index, &mut report, observe(token), expected, pin);
                        }
                        while !scratch.contacts.by_number.is_empty() {
                            meter.visit().await;
                            let _ = scratch.contacts.by_number.pop_first();
                        }
                    }
                    for (order, pin) in part.definition.pins().iter().enumerate() {
                        meter.pin().await;
                        scratch.drivers.index(part.ordinal, order, &pin.number, project.effective_pin(part, pin).1);
                        project.check_unmarked_pin(part, &scratch.index, &mut report, observe(pin));
                    }
                }
                scratch.contacts.wire_findings(project, &mut report, meter).await;
                RuleResult::NoConnectCheck(report)
            }
            RuleKind::Bus => RuleResult::BusCheck(scratch.bus_work.evaluate(project, &scratch.contacts, &mut scratch.net_names_work, meter).await),
            RuleKind::HierarchyPairing => RuleResult::HierarchyPairing(scratch.hierarchy_pairing_work.evaluate(project, revision, meter).await),
            RuleKind::UndrivenInput | RuleKind::MultiplyDriven => {
                if scratch.drivers.needs_graph(rule.kind) {
                    scratch.net_names_work.ensure_graph(project, &scratch.contacts, meter).await;
                    scratch.net_names_work.assign_display_names(project, &scratch.contacts, meter).await;
                }
                scratch.drivers.evaluate(project, revision, rule.kind, &scratch.index, &scratch.net_names_work, meter).await
            }
            RuleKind::ConnectedPin => {
                let mut findings = Vec::new();
                let mut total_findings = 0;
                for part in project.components.values() {
                    meter.visit().await;
                    for pin in part.definition.pins() {
                        meter.pin().await;
                        connected_pin(project, part, observe(pin), &scratch.index, &mut findings, &mut total_findings);
                    }
                }
                RuleResult::PinFindings(PinFindingsReport {
                    project: project.id(),
                    revision,
                    truncated: total_findings > findings.len(),
                    findings,
                    total_findings,
                })
            }
            RuleKind::LabelNames => RuleResult::LabelNames(scratch.label_names_work.evaluate(project, &scratch.contacts, severities, meter).await),
            RuleKind::NetNames => RuleResult::NetNames(scratch.net_names_work.evaluate(project, &scratch.contacts, meter).await),
        };
        rules.push(RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result });
    }
}

// Completed bus and driver rules can own net-sized name lists even after all graph scratch is gone.
async fn retire_rules(mut rules: Vec<RuleRun>, meter: Arc<Meter>) -> Option<Report> {
    for rule in &mut rules {
        drivers::retire_findings(&mut rule.result, &meter).await;
        if let RuleResult::BusCheck(report) = &mut rule.result {
            while !report.findings.is_empty() {
                meter.visit().await;
                buses::pop_finding(&mut report.findings);
                observe(());
            }
        }
    }
    None
}

/// Run the job: collect rule results until done or discarded, retire the scratch indexes one
/// entry per yield, then return the report stamped with `revision` and `severities`, or `None`
/// after retiring the partial results when the job was discarded.
async fn evaluate(project: Arc<Project>, revision: u64, severities: Severities, meter: Arc<Meter>) -> Option<Report> {
    // Keep project-sized indexes outside the interruptible future. Discarding its loop cursors
    // skips all remaining evaluation, but cannot bypass retirement of the entries already built.
    let mut scratch = Scratch::default();
    let mut rules = Vec::new();
    let mut conflicts = pin_conflict::cooperative::Work::default();
    let mut screen = Screen::new(project.erc_waivers());
    {
        let mut work = std::pin::pin!(collect(&project, revision, severities, &meter, &mut scratch, &mut rules, &mut screen, &mut conflicts));
        poll_fn(|cx| if meter.discard.load(Ordering::Relaxed) { Poll::Ready(()) } else { work.as_mut().poll(cx) }).await;
    }
    meter.stage.store(2 + RULES.len(), Ordering::Relaxed);
    loop {
        meter.visit().await;
        if !scratch.retire_one() && !conflicts.retire_one() {
            break;
        }
        observe(());
    }
    let report = if meter.discard.load(Ordering::Relaxed) {
        retire_rules(rules, meter.clone()).await
    } else {
        Some(finish_report(&project, revision, severities, rules, screen))
    };
    meter.stage.store(3 + RULES.len(), Ordering::Relaxed);
    report
}
