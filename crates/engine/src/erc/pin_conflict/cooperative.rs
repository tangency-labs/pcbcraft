//! Reuse the batch graph, including a sheet-local projection for boundary cells.
use super::*;
use crate::erc::batch::{Meter, Scratch};
use crate::nets::{Anchor, State};
use crate::schematic::{Terminal, wiring::PinNumber};

#[cfg(test)]
thread_local! {
    pub(super) static ANCHOR_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub(in crate::erc) struct Work {
    indices: BTreeMap<(u64, PinNumber), usize>,
    ids: BTreeMap<Anchor, (usize, Uuid)>,
    pins: BTreeMap<(usize, PinKey), Vec<Appearance>>,
    local: BTreeMap<(usize, PinKey), Vec<Appearance>>,
    interfaces: BTreeMap<(usize, InterfaceOrder), Member>,
    first_pin: BTreeMap<usize, PinKey>,
    first_interface: BTreeMap<usize, (Uuid, InterfaceOrder)>,
    checked: BTreeMap<usize, Option<Uuid>>,
    ordered: BTreeMap<Group, usize>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Pins(PinKey),
    Interfaces(Uuid, InterfaceOrder),
}

impl Work {
    pub(in crate::erc) fn retire_one(&mut self) -> bool {
        self.indices.pop_first().is_some()
            || self.ids.pop_first().is_some()
            || self.pins.pop_first().is_some()
            || self.local.pop_first().is_some()
            || self.interfaces.pop_first().is_some()
            || self.first_pin.pop_first().is_some()
            || self.first_interface.pop_first().is_some()
            || self.checked.pop_first().is_some()
            || self.ordered.pop_first().is_some()
    }

    fn interface(&mut self, graph: &Scratch<'_>, target: SheetTarget, order: InterfaceOrder, member: Member) {
        let Some(group) = graph.local_net(order.endpoint()) else { return };
        let first = self.first_interface.entry(group).or_insert((target.id(), order));
        first.1 = first.1.min(order);
        self.interfaces.insert((group, order), member);
    }

    async fn index(&mut self, project: &Project, graph: &Scratch<'_>, meter: &Meter) {
        for (i, record) in project.net_registry.records.iter().enumerate() {
            meter.visit().await;
            if matches!(record.state, State::Active {}) {
                self.ids.entry(record.primary.clone()).or_insert((i, record.id));
            }
        }
        for part in project.components.values() {
            meter.visit().await;
            for (i, pin) in part.definition.pins().iter().enumerate() {
                meter.visit().await;
                if let Some(number) = PinNumber::new(&pin.number) {
                    self.indices.insert((part.ordinal, number), i);
                }
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                for pin in symbol.unit_definition().pins() {
                    meter.visit().await;
                    if symbol.definition.power_terminal() == Some(pin.number.as_str()) {
                        continue;
                    }
                    let Some(number) = PinNumber::new(&pin.number) else { continue };
                    let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, number));
                    let Some(net) = graph.net(end) else { continue };
                    let Some(&i) = self.indices.get(&(symbol.component, number)) else { continue };
                    let key = (symbol.component, i);
                    let at = crate::erc::batch::pin_position(symbol, pin.offset);
                    let appearance = Appearance { sheet: target, symbol: symbol.id(), at };
                    let first = self.first_pin.entry(net).or_insert(key);
                    *first = (*first).min(key);
                    self.pins.entry((net, key)).or_default().push(appearance.clone());
                    if let Some(local) = graph.local_net(end) {
                        self.local.entry((local, key)).or_default().push(appearance);
                    }
                }
            }
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                let Some(index) = graph.sheet(block.child) else { continue };
                let labels = &project.sheets[index].labels;
                use crate::schematic::GRID_NM;
                let authored = block.size.unwrap_or(Point { x_nm: 16 * GRID_NM, y_nm: 10 * GRID_NM });
                let mut size = Point { x_nm: authored.x_nm.max(8 * GRID_NM), y_nm: authored.y_nm.max(6 * GRID_NM) };
                for label in labels.iter() {
                    meter.visit().await;
                    label.grow_parent_size(&mut size);
                }
                for label in labels.iter() {
                    meter.visit().await;
                    let order = InterfaceOrder { is_label: false, owner_id: block.id, label_id: label.id };
                    let endpoint = Endpoint::SheetPin {
                        sheet: target,
                        sheet_symbol: format!("sheet-symbol-{}", block.id),
                        label: format!("label-{}", label.id),
                        name: label.name.clone(),
                        at: label.parent_appearance(block.at, size).at,
                    };
                    self.interface(graph, target, order, Member { kind: ConnectionKind::from_sheet_pin(label.direction), endpoint });
                }
            }
            for label in sheet.labels.iter() {
                meter.visit().await;
                let order = InterfaceOrder { is_label: true, owner_id: 0, label_id: label.id };
                let endpoint =
                    Endpoint::HierarchicalLabel { sheet: target, label: format!("label-{}", label.id), name: label.name.clone(), at: label.at };
                self.interface(graph, target, order, Member { kind: ConnectionKind::from_hierarchical_label(label.direction), endpoint });
            }
        }
        while let Some((net, key)) = self.first_pin.pop_first() {
            meter.visit().await;
            self.ordered.insert(Group::Pins(key), net);
        }
        while let Some((local, (sheet, first))) = self.first_interface.pop_first() {
            meter.visit().await;
            self.ordered.insert(Group::Interfaces(sheet, first), local);
        }
    }

    pub(in crate::erc) async fn evaluate(&mut self, project: &Project, revision: u64, graph: &Scratch<'_>, meter: &Meter) -> Report {
        self.index(project, graph, meter).await;
        let mut report = Report {
            project: project.id(),
            revision,
            findings: Vec::new(),
            total_findings: 0,
            error_count: 0,
            warning_count: 0,
            nets_checked: 0,
            cell_checks: 0,
            truncated: false,
        };
        let table = ConflictTable::defaults();
        while let Some((group, index)) = self.ordered.pop_first() {
            meter.visit().await;
            let (net, sheet, pins) = match group {
                Group::Pins(_) => (index, None, &mut self.pins),
                Group::Interfaces(sheet, first) => {
                    let Some(net) = graph.net(first.endpoint()) else { continue };
                    (net, Some(SheetTarget { project: project.id(), sheet }), &mut self.local)
                }
            };
            let mut buckets: [KindBucket; ConnectionKind::COUNT] = std::array::from_fn(|_| KindBucket::default());
            let mut count = 0;
            while let Some((&key, _)) = pins.range((index, (0, 0))..=(index, (u64::MAX, usize::MAX))).next() {
                meter.visit().await;
                let Some(appearances) = pins.remove(&key) else { break };
                let (_, (ordinal, pin)) = key;
                if let Some(member) = project.pin_member(ordinal, pin, appearances) {
                    buckets[member.kind.index()].push(member);
                    count += 1;
                }
            }
            if let Group::Interfaces(_, first) = group {
                while let Some((&key, _)) = self.interfaces.range((index, first)..).next() {
                    if key.0 != index {
                        break;
                    }
                    meter.visit().await;
                    let Some(member) = self.interfaces.remove(&key) else { break };
                    buckets[member.kind.index()].push(member);
                    count += 1;
                }
            }
            if count < 2 {
                continue;
            }
            // Many local groups can share one flattened net, including an unregistered one.
            let net_id = if let Some(&cached) = self.checked.get(&net) {
                cached
            } else {
                let mut earliest = None;
                for anchor in graph.anchors(net) {
                    meter.visit().await;
                    #[cfg(test)]
                    ANCHOR_VISITS.set(ANCHOR_VISITS.get() + 1);
                    if let Some(&entry) = self.ids.get(anchor)
                        && earliest.is_none_or(|old| entry < old)
                    {
                        earliest = Some(entry);
                    }
                }
                let id = earliest.map(|(_, id)| id);
                self.checked.insert(net, id);
                id
            };
            let (scope_key, first, second) = match group {
                Group::Pins((part, pin)) => {
                    let scope = net_id.map_or_else(
                        || format!("terminal/component-{part}/{}", project.components[&part].definition.pins()[pin].number),
                        |id| format!("net/{id}"),
                    );
                    (scope, 0..PIN_KIND_COUNT, 0..PIN_KIND_COUNT)
                }
                Group::Interfaces(id, order) => {
                    (format!("sheet/{id}/interface/{}", order.key_token()), 0..ConnectionKind::COUNT, PIN_KIND_COUNT..ConnectionKind::COUNT)
                }
            };
            let context = NetContext { net_id, net_name: graph.name(net), sheet, scope_key: &scope_key, circuit: &[] };
            evaluate_buckets(&mut report, &mut Screen::default(), &table, &buckets, first, second, &context);
        }
        report.nets_checked = self.checked.len();
        report.truncated = report.total_findings > report.findings.len() || report.findings.iter().any(|finding| finding.members_truncated);
        report
    }
}
