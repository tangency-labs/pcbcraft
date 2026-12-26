//! Cooperative bus and bus-entry evaluation for [`super::ErcJob`].
//!
//! Avoids calling `Project::borrowed_electrical_connectivity()` on the cold snapshot: when any
//! sheet has bus entries, it shares [`super::net_names::NetNamesWork`]'s cooperatively built
//! connectivity graph. Every loop over buses, bus legs, labels, wires, contacts and entries
//! yields through `meter.visit().await`, and every working container lives on [`BusWork`] so
//! completion or `discard` retires all entries one at a time without blocking interactive frames.

use super::{
    Contacts, Meter,
    net_names::{NetNamesWork, pop_nested_vec, pop_vec_map},
    observe, pin_position,
};
use crate::{
    Project, SheetTarget, buses,
    net_labels::{Style, bus},
    schematic::{Point, Terminal, WireEndpoint, wiring::PinNumber},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
};

type BusRailEnds = BTreeMap<i64, Vec<(i64, usize, i32)>>;

fn pop_set_map<K: Ord, V: Ord>(map: &mut BTreeMap<K, BTreeSet<V>>) -> bool {
    let Some(mut entry) = map.first_entry() else {
        return false;
    };
    if entry.get_mut().pop_first().is_some() {
        if entry.get().is_empty() {
            entry.remove();
        }
        return true;
    }
    entry.remove();
    true
}

fn pop_set_vec<V: Ord>(vecs: &mut Vec<BTreeSet<V>>) -> bool {
    let Some(last) = vecs.last_mut() else {
        return false;
    };
    if last.pop_first().is_some() {
        if last.is_empty() {
            vecs.pop();
        }
        return true;
    }
    vecs.pop();
    true
}

fn pop_member_nets(vecs: &mut Vec<BTreeMap<usize, Vec<String>>>) -> bool {
    let Some(last) = vecs.last_mut() else {
        return false;
    };
    if pop_vec_map(last) {
        if last.is_empty() {
            vecs.pop();
        }
        return true;
    }
    vecs.pop();
    true
}

pub(super) fn pop_finding(findings: &mut Vec<buses::Finding>) -> bool {
    let Some(last) = findings.last_mut() else {
        return false;
    };
    if last.names.pop().is_some() {
        #[cfg(test)]
        crate::erc::RELEASED_BUS_NAMES.set(crate::erc::RELEASED_BUS_NAMES.get() + 1);
        if last.names.is_empty() {
            findings.pop();
        }
        return true;
    }
    findings.pop();
    true
}

#[derive(Default)]
pub(super) struct BusWork {
    uf_parent: Vec<usize>,
    uf_size: Vec<usize>,
    uf_min_bus: Vec<usize>,
    bus_end_points: BTreeMap<(i64, i64), Vec<usize>>,
    bus_end_points_yx: BTreeMap<(i64, i64), usize>,
    bus_vert_ends: BusRailEnds,
    bus_horiz_ends: BusRailEnds,
    grouped_buses: BTreeMap<usize, Vec<usize>>,
    group_first_bus: Vec<usize>,
    bus_to_group: Vec<usize>,
    query_points: BTreeSet<(i64, i64)>,
    query_points_yx: BTreeSet<(i64, i64)>,
    query_vert: BTreeMap<i64, Vec<i64>>,
    query_horiz: BTreeMap<i64, Vec<i64>>,
    point_groups: BTreeMap<(i64, i64), BTreeSet<usize>>,
    group_labels: Vec<Vec<String>>,
    group_width_conflict: Vec<buses::WidthConflict>,
    group_status: Vec<buses::BusStatus>,
    group_members: Vec<Vec<String>>,
    group_first_member_set: Vec<BTreeSet<String>>,
    label_members_buf: Vec<String>,
    label_member_set: BTreeSet<String>,
    member_anchors: BTreeMap<String, WireEndpoint>,
    member_nets: Vec<BTreeMap<usize, Vec<String>>>,
    entry_end_set: BTreeSet<(i64, i64)>,
    entry_end_yx: BTreeSet<(i64, i64)>,
    entry_end_vert: BTreeMap<i64, Vec<i64>>,
    entry_end_horiz: BTreeMap<i64, Vec<i64>>,
    endpoint_positions: BTreeMap<WireEndpoint, Point>,
    wire_path_buf: Vec<Point>,
    entry_end_touched: BTreeSet<(i64, i64)>,
    entry_end_nets: BTreeMap<(i64, i64), BTreeSet<usize>>,
    entry_names: BTreeSet<String>,
    entry_matches: BTreeSet<String>,
    entry_names_out: Vec<String>,
    findings: Vec<buses::Finding>,
    total_findings: usize,
    total_errors: usize,
    truncated: bool,
}

impl BusWork {
    fn retire_sheet_one(&mut self) -> bool {
        self.uf_parent.pop().is_some()
            || self.uf_size.pop().is_some()
            || self.uf_min_bus.pop().is_some()
            || pop_vec_map(&mut self.bus_end_points)
            || self.bus_end_points_yx.pop_first().is_some()
            || pop_vec_map(&mut self.bus_vert_ends)
            || pop_vec_map(&mut self.bus_horiz_ends)
            || pop_vec_map(&mut self.grouped_buses)
            || self.group_first_bus.pop().is_some()
            || self.bus_to_group.pop().is_some()
            || self.query_points.pop_first().is_some()
            || self.query_points_yx.pop_first().is_some()
            || pop_vec_map(&mut self.query_vert)
            || pop_vec_map(&mut self.query_horiz)
            || pop_set_map(&mut self.point_groups)
            || pop_nested_vec(&mut self.group_labels)
            || self.group_width_conflict.pop().is_some()
            || self.group_status.pop().is_some()
            || pop_nested_vec(&mut self.group_members)
            || pop_set_vec(&mut self.group_first_member_set)
            || self.label_members_buf.pop().is_some()
            || self.label_member_set.pop_first().is_some()
            || self.member_anchors.pop_first().is_some()
            || pop_member_nets(&mut self.member_nets)
            || self.entry_end_set.pop_first().is_some()
            || self.entry_end_yx.pop_first().is_some()
            || pop_vec_map(&mut self.entry_end_vert)
            || pop_vec_map(&mut self.entry_end_horiz)
            || self.endpoint_positions.pop_first().is_some()
            || self.wire_path_buf.pop().is_some()
            || self.entry_end_touched.pop_first().is_some()
            || pop_set_map(&mut self.entry_end_nets)
            || self.entry_names.pop_first().is_some()
            || self.entry_matches.pop_first().is_some()
            || self.entry_names_out.pop().is_some()
    }

    pub(super) fn retire_one(&mut self) -> bool {
        self.retire_sheet_one() || pop_finding(&mut self.findings)
    }

    async fn drain_sheet_scratch(&mut self, meter: &Meter) {
        while self.retire_sheet_one() {
            meter.visit().await;
            observe(());
        }
    }

    /// Bounded by `log2(MAX_BUSES) <= 8` hops because union-by-size keeps every tree balanced.
    fn uf_root(&self, mut x: usize) -> usize {
        while self.uf_parent[x] != x {
            x = self.uf_parent[x];
        }
        x
    }

    fn uf_union(&mut self, a: usize, b: usize) {
        let (mut ra, mut rb) = (self.uf_root(a), self.uf_root(b));
        if ra == rb {
            return;
        }
        if self.uf_size[ra] < self.uf_size[rb] {
            std::mem::swap(&mut ra, &mut rb);
        }
        self.uf_parent[rb] = ra;
        self.uf_size[ra] += self.uf_size[rb];
        self.uf_min_bus[ra] = self.uf_min_bus[ra].min(self.uf_min_bus[rb]);
    }

    fn mark_bus_rail(rail_map: &mut BusRailEnds, rail: i64, lo: i64, hi: i64) -> Option<usize> {
        let ends = rail_map.get_mut(&rail)?;
        let a = ends.partition_point(|&(coord, _, _)| coord < lo);
        let b = ends.partition_point(|&(coord, _, _)| coord <= hi);
        if a >= b {
            return None;
        }
        if a + 1 < b {
            ends[b - 1].2 += 1;
            ends[a].2 -= 1;
        }
        Some(ends[a].1)
    }

    fn note_entry_contact(&mut self, at: Point, end: WireEndpoint, net_names_work: &NetNamesWork) {
        let key = (at.x_nm, at.y_nm);
        if self.entry_end_set.contains(&key) {
            self.entry_end_touched.insert(key);
            if let Some(net) = net_names_work.net_of(end) {
                self.entry_end_nets.entry(key).or_default().insert(net);
            }
        }
    }

    async fn evaluate_sheet(
        &mut self,
        project: &Project,
        sheet_index: usize,
        contacts: &Contacts<'_>,
        net_names_work: &mut NetNamesWork,
        meter: &Meter,
    ) {
        let sheet = &project.sheets[sheet_index];
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let bus_count = sheet.buses.len();

        // 1. Group buses cooperatively via rail-indexed endpoint matching and union-by-size.
        for i in 0..bus_count {
            meter.visit().await;
            observe(i);
            self.uf_parent.push(i);
            self.uf_size.push(1);
            self.uf_min_bus.push(i);
        }
        for (i, bus) in sheet.buses.iter().enumerate() {
            meter.visit().await;
            let bus = observe(bus);
            for end in bus.ends() {
                self.bus_end_points.entry((end.x_nm, end.y_nm)).or_default().push(i);
            }
        }
        while let Some((&pt, _)) = self.bus_end_points.first_key_value() {
            let Some(first) = self.bus_end_points.get_mut(&pt).and_then(Vec::pop) else {
                self.bus_end_points.remove(&pt);
                continue;
            };
            meter.visit().await;
            let first = observe(first);
            let (x, y) = pt;
            self.bus_vert_ends.entry(x).or_default().push((y, first, 0));
            self.bus_end_points_yx.insert((y, x), first);
            while let Some(other) = self.bus_end_points.get_mut(&pt).and_then(Vec::pop) {
                meter.visit().await;
                self.uf_union(first, observe(other));
            }
            self.bus_end_points.remove(&pt);
        }
        while let Some(((y, x), rep)) = self.bus_end_points_yx.pop_first() {
            meter.visit().await;
            self.bus_horiz_ends.entry(y).or_default().push((x, observe(rep), 0));
        }
        if !self.bus_vert_ends.is_empty() {
            for (i, bus) in sheet.buses.iter().enumerate() {
                meter.visit().await;
                let bus = observe(bus);
                if let Some(&first) = bus.points.first()
                    && let Some(ends) = self.bus_vert_ends.get(&first.x_nm)
                    && let Ok(idx) = ends.binary_search_by_key(&first.y_nm, |&(y, _, _)| y)
                {
                    self.uf_union(i, ends[idx].1);
                }
                for leg in bus.points.windows(2) {
                    meter.visit().await;
                    let (a, b) = (observe(leg[0]), leg[1]);
                    if a.x_nm == b.x_nm
                        && let Some(rep) = Self::mark_bus_rail(&mut self.bus_vert_ends, a.x_nm, a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm))
                    {
                        self.uf_union(i, rep);
                    }
                    if a.y_nm == b.y_nm
                        && let Some(rep) = Self::mark_bus_rail(&mut self.bus_horiz_ends, a.y_nm, a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm))
                    {
                        self.uf_union(i, rep);
                    }
                }
            }
            while let Some(&x) = self.bus_vert_ends.keys().next() {
                let mut cover = 0i32;
                loop {
                    let popped = self.bus_vert_ends.get_mut(&x).and_then(Vec::pop);
                    let Some((_, rep, delta)) = popped else {
                        self.bus_vert_ends.remove(&x);
                        break;
                    };
                    meter.visit().await;
                    observe(rep);
                    cover += delta;
                    if cover > 0
                        && let Some(&(_, prev_rep, _)) = self.bus_vert_ends.get(&x).and_then(|v| v.last())
                    {
                        self.uf_union(rep, prev_rep);
                    }
                }
            }
            while let Some(&y) = self.bus_horiz_ends.keys().next() {
                let mut cover = 0i32;
                loop {
                    let popped = self.bus_horiz_ends.get_mut(&y).and_then(Vec::pop);
                    let Some((_, rep, delta)) = popped else {
                        self.bus_horiz_ends.remove(&y);
                        break;
                    };
                    meter.visit().await;
                    observe(rep);
                    cover += delta;
                    if cover > 0
                        && let Some(&(_, prev_rep, _)) = self.bus_horiz_ends.get(&y).and_then(|v| v.last())
                    {
                        self.uf_union(rep, prev_rep);
                    }
                }
            }
        }
        for i in 0..bus_count {
            meter.visit().await;
            let r = self.uf_root(observe(i));
            let key = self.uf_min_bus[r];
            self.grouped_buses.entry(key).or_default().push(i);
            self.bus_to_group.push(0);
        }
        while let Some((&first_bus, _)) = self.grouped_buses.first_key_value() {
            let group = self.group_first_bus.len();
            self.group_first_bus.push(first_bus);
            while let Some(bus_index) = self.grouped_buses.get_mut(&first_bus).and_then(Vec::pop) {
                meter.visit().await;
                self.bus_to_group[observe(bus_index)] = group;
            }
            self.grouped_buses.remove(&first_bus);
        }

        // 2. Index which bus groups touch each bus label and bus entry anchor point.
        for label in sheet.net_labels.iter() {
            meter.visit().await;
            let label = observe(label);
            if label.style == Style::Bus {
                self.query_points.insert((label.at.x_nm, label.at.y_nm));
                self.query_points_yx.insert((label.at.y_nm, label.at.x_nm));
            }
        }
        for entry in sheet.bus_entries.iter() {
            meter.visit().await;
            let at = observe(entry).at;
            self.query_points.insert((at.x_nm, at.y_nm));
            self.query_points_yx.insert((at.y_nm, at.x_nm));
        }
        while let Some((x, y)) = self.query_points.pop_first() {
            meter.visit().await;
            self.query_vert.entry(x).or_default().push(observe(y));
        }
        while let Some((y, x)) = self.query_points_yx.pop_first() {
            meter.visit().await;
            self.query_horiz.entry(y).or_default().push(observe(x));
        }
        if !self.query_vert.is_empty() {
            for (i, bus) in sheet.buses.iter().enumerate() {
                meter.visit().await;
                let bus = observe(bus);
                let group = self.bus_to_group[i];
                if bus.points.len() == 1 {
                    let pt = bus.points[0];
                    if self.query_vert.get(&pt.x_nm).is_some_and(|ys| ys.binary_search(&pt.y_nm).is_ok()) {
                        meter.visit().await;
                        self.point_groups.entry((pt.x_nm, pt.y_nm)).or_default().insert(observe(group));
                    }
                }
                for leg in bus.points.windows(2) {
                    meter.visit().await;
                    let (a, b) = (observe(leg[0]), leg[1]);
                    if a.x_nm == b.x_nm
                        && let Some(ys) = self.query_vert.get(&a.x_nm)
                    {
                        let lo = a.y_nm.min(b.y_nm);
                        let hi = a.y_nm.max(b.y_nm);
                        let start = ys.partition_point(|&y| y < lo);
                        let end = ys.partition_point(|&y| y <= hi);
                        for idx in start..end {
                            meter.visit().await;
                            let y = observe(self.query_vert[&a.x_nm][idx]);
                            self.point_groups.entry((a.x_nm, y)).or_default().insert(group);
                        }
                    }
                    if a.y_nm == b.y_nm
                        && let Some(xs) = self.query_horiz.get(&a.y_nm)
                    {
                        let lo = a.x_nm.min(b.x_nm);
                        let hi = a.x_nm.max(b.x_nm);
                        let start = xs.partition_point(|&x| x < lo);
                        let end = xs.partition_point(|&x| x <= hi);
                        for idx in start..end {
                            meter.visit().await;
                            let x = observe(self.query_horiz[&a.y_nm][idx]);
                            self.point_groups.entry((x, a.y_nm)).or_default().insert(group);
                        }
                    }
                }
            }
        }

        // 3. Classify bus groups by their touching bus labels and emit bus-level findings.
        let group_count = self.group_first_bus.len();
        for g in 0..group_count {
            meter.visit().await;
            observe(g);
            self.group_labels.push(Vec::new());
            self.group_width_conflict.push(buses::WidthConflict::default());
            self.group_status.push(buses::BusStatus::Unnamed);
            self.group_members.push(Vec::new());
            self.group_first_member_set.push(BTreeSet::new());
        }
        for label in sheet.net_labels.iter() {
            meter.visit().await;
            let label = observe(label);
            if label.style != Style::Bus {
                continue;
            }
            let key = (label.at.x_nm, label.at.y_nm);
            if !self.point_groups.contains_key(&key) {
                continue;
            }
            let valid_members = match bus::members(&label.name) {
                Ok(members) => {
                    self.label_members_buf = members;
                    let len = self.label_members_buf.len();
                    for idx in 0..len {
                        meter.visit().await;
                        self.label_member_set.insert(observe(self.label_members_buf[idx].clone()));
                    }
                    true
                }
                Err(_) => false,
            };
            let mut cursor: Option<usize> = None;
            loop {
                let next_group = self.point_groups.get(&key).and_then(|groups| match cursor {
                    None => groups.first().copied(),
                    Some(prev) => groups.range((Bound::Excluded(prev), Bound::Unbounded)).next().copied(),
                });
                let Some(g) = next_group else {
                    break;
                };
                cursor = Some(g);
                meter.visit().await;
                observe(g);
                self.group_labels[g].push(label.object_id());
                self.group_width_conflict[g].record(&label.name);
                if !valid_members {
                    continue;
                }
                match self.group_status[g] {
                    buses::BusStatus::Unnamed => {
                        self.group_status[g] = buses::BusStatus::Named;
                        let len = self.label_members_buf.len();
                        for idx in 0..len {
                            meter.visit().await;
                            let name = observe(self.label_members_buf[idx].clone());
                            self.group_first_member_set[g].insert(name.clone());
                            self.group_members[g].push(name);
                        }
                    }
                    buses::BusStatus::Named => {
                        if self.group_first_member_set[g] != self.label_member_set {
                            self.group_status[g] = buses::BusStatus::LabelConflict;
                            while self.group_members[g].pop().is_some() {
                                meter.visit().await;
                                observe(());
                            }
                            while self.group_first_member_set[g].pop_first().is_some() {
                                meter.visit().await;
                                observe(());
                            }
                        }
                    }
                    buses::BusStatus::LabelConflict => {}
                }
            }
            while self.label_members_buf.pop().is_some() || self.label_member_set.pop_first().is_some() {
                meter.visit().await;
                observe(());
            }
        }
        for g in 0..group_count {
            meter.visit().await;
            observe(g);
            let (rule, severity, take_labels) = match self.group_status[g] {
                buses::BusStatus::Named => continue,
                buses::BusStatus::Unnamed => ("bus_unnamed", "warning", false),
                buses::BusStatus::LabelConflict => ("bus_label_conflict", "error", true),
            };
            self.total_findings += 1;
            self.total_errors += usize::from(severity == "error");
            if self.findings.len() < buses::MAX_FINDINGS {
                let first = self.group_first_bus[g];
                let bus = &sheet.buses[first];
                let object = bus.object_id();
                let at = bus.points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 });
                let names = if take_labels { std::mem::take(&mut self.group_labels[g]) } else { Vec::new() };
                let message = if take_labels { std::mem::take(&mut self.group_width_conflict[g]).into_message() } else { None };
                self.findings.push(buses::Finding { key: format!("{rule}/{object}"), rule, severity, sheet: target, object, at, names, message });
            } else {
                self.truncated = true;
            }
        }

        // 4. Evaluate bus entries only when present on this sheet, reusing NetNamesWork's graph.
        if sheet.bus_entries.is_empty() {
            self.drain_sheet_scratch(meter).await;
            return;
        }
        net_names_work.ensure_graph(project, contacts, meter).await;

        // Same-sheet member anchors in exact `Project::member_contact` precedence order.
        for label in sheet.net_labels.iter() {
            meter.visit().await;
            let label = observe(label);
            if label.style.contact() {
                let resolved = contacts.expressions.get(target, &label.name).into_owned();
                self.member_anchors.entry(resolved).or_insert(WireEndpoint::NetLabel(label.id));
            }
        }
        for label in sheet.labels.iter() {
            meter.visit().await;
            let label = observe(label);
            let resolved = contacts.expressions.get(target, &label.name).into_owned();
            self.member_anchors.entry(resolved).or_insert(WireEndpoint::Label(label.id));
        }
        for symbol in sheet.symbols.iter() {
            meter.visit().await;
            let symbol = observe(symbol);
            let Some(number) = symbol.definition.power_terminal() else { continue };
            let Some(index) = symbol.unit_definition().pin_index(number) else { continue };
            let Some(component) = project.components.get(&symbol.component) else { continue };
            let pin = &symbol.unit_definition().pins()[index];
            let Some(pin_number) = PinNumber::new(&pin.number) else { continue };
            let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, pin_number));
            let resolved = contacts.expressions.get(target, component.value()).into_owned();
            self.member_anchors.entry(resolved).or_insert(end);
        }
        // A sheet pin is the fallback after labels and power symbols. Resolve in the child,
        // retaining the first matching pin in sheet-symbol order without joining pins by name.
        for block in sheet.subsheets.iter() {
            meter.visit().await;
            let Some(&ci) = contacts.sheets.get(&observe(block).child) else { continue };
            let child = SheetTarget { project: project.id(), sheet: block.child };
            for label in project.sheets[ci].labels.iter() {
                meter.visit().await;
                let resolved = contacts.expressions.get(child, &observe(label).name).into_owned();
                self.member_anchors.entry(resolved).or_insert(WireEndpoint::SheetPin(label.id));
            }
        }
        for g in 0..group_count {
            meter.visit().await;
            observe(g);
            self.member_nets.push(BTreeMap::new());
            let member_len = self.group_members[g].len();
            for m in 0..member_len {
                meter.visit().await;
                let name = observe(self.group_members[g][m].as_str());
                if let Some(net) = self.member_anchors.get(name).copied().and_then(|end| net_names_work.net_of(end)) {
                    self.member_nets[g].entry(net).or_default().push(name.to_owned());
                }
            }
        }

        // Index entry wire-end points and match sheet contacts and wire routes in one pass.
        for entry in sheet.bus_entries.iter() {
            meter.visit().await;
            let end = observe(entry).wire_end();
            self.entry_end_set.insert((end.x_nm, end.y_nm));
            self.entry_end_yx.insert((end.y_nm, end.x_nm));
        }
        {
            let mut cursor: Option<(i64, i64)> = None;
            loop {
                let next_pt = match cursor {
                    None => self.entry_end_set.first().copied(),
                    Some(prev) => self.entry_end_set.range((Bound::Excluded(prev), Bound::Unbounded)).next().copied(),
                };
                let Some((x, y)) = next_pt else {
                    break;
                };
                cursor = Some((x, y));
                meter.visit().await;
                self.entry_end_vert.entry(x).or_default().push(observe(y));
            }
        }
        while let Some((y, x)) = self.entry_end_yx.pop_first() {
            meter.visit().await;
            self.entry_end_horiz.entry(y).or_default().push(observe(x));
        }

        for symbol in sheet.symbols.iter() {
            meter.visit().await;
            let symbol = observe(symbol);
            for pin in symbol.unit_definition().pins() {
                meter.visit().await;
                let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, number));
                let at = pin_position(symbol, pin.offset);
                self.endpoint_positions.insert(end, at);
                self.note_entry_contact(at, end, net_names_work);
            }
        }
        for label in sheet.net_labels.iter() {
            meter.visit().await;
            let label = observe(label);
            if !label.style.contact() {
                continue;
            }
            let end = WireEndpoint::NetLabel(label.id);
            self.endpoint_positions.insert(end, label.at);
            self.note_entry_contact(label.at, end, net_names_work);
        }
        for label in sheet.labels.iter() {
            meter.visit().await;
            let label = observe(label);
            let end = WireEndpoint::Label(label.id);
            self.endpoint_positions.insert(end, label.at);
            self.note_entry_contact(label.at, end, net_names_work);
        }
        for block in sheet.subsheets.iter() {
            meter.visit().await;
            let block = observe(block);
            let Some(&ci) = contacts.sheets.get(&block.child) else { continue };
            let child = &project.sheets[ci];
            use crate::schematic::GRID_NM;
            let authored = block.size.unwrap_or(Point { x_nm: 16 * GRID_NM, y_nm: 10 * GRID_NM });
            let mut size = Point { x_nm: authored.x_nm.max(8 * GRID_NM), y_nm: authored.y_nm.max(6 * GRID_NM) };
            for label in child.labels.iter() {
                meter.visit().await;
                observe(label).grow_parent_size(&mut size);
            }
            for label in child.labels.iter() {
                meter.visit().await;
                let pin = observe(label).parent_appearance(block.at, size);
                let end = WireEndpoint::SheetPin(pin.label.id);
                self.endpoint_positions.insert(end, pin.at);
                self.note_entry_contact(pin.at, end, net_names_work);
            }
        }
        for (&id, &at) in sheet.junctions.iter() {
            meter.visit().await;
            self.endpoint_positions.insert(WireEndpoint::Junction(observe(id)), at);
        }
        for wire in sheet.wires.iter() {
            meter.visit().await;
            let wire = observe(wire);
            let [Some(from), Some(to)] = wire.endpoints().map(|end| self.endpoint_positions.get(&end).copied()) else {
                continue;
            };
            self.wire_path_buf = crate::wire::wire_path(wire, from, to);
            let wire_net = net_names_work.net_of(wire.endpoints()[0]);
            if self.wire_path_buf.len() == 1 {
                let pt = self.wire_path_buf[0];
                let key = (pt.x_nm, pt.y_nm);
                if self.entry_end_set.contains(&key) {
                    meter.visit().await;
                    observe(key);
                    self.entry_end_touched.insert(key);
                    if let Some(net) = wire_net {
                        self.entry_end_nets.entry(key).or_default().insert(net);
                    }
                }
            }
            let leg_count = self.wire_path_buf.len().saturating_sub(1);
            for i in 0..leg_count {
                meter.visit().await;
                let a = observe(self.wire_path_buf[i]);
                let b = self.wire_path_buf[i + 1];
                if a.x_nm == b.x_nm
                    && let Some(ys) = self.entry_end_vert.get(&a.x_nm)
                {
                    let lo = a.y_nm.min(b.y_nm);
                    let hi = a.y_nm.max(b.y_nm);
                    let start = ys.partition_point(|&y| y < lo);
                    let end = ys.partition_point(|&y| y <= hi);
                    for idx in start..end {
                        meter.visit().await;
                        let key = (a.x_nm, observe(self.entry_end_vert[&a.x_nm][idx]));
                        self.entry_end_touched.insert(key);
                        if let Some(net) = wire_net {
                            self.entry_end_nets.entry(key).or_default().insert(net);
                        }
                    }
                }
                if a.y_nm == b.y_nm
                    && let Some(xs) = self.entry_end_horiz.get(&a.y_nm)
                {
                    let lo = a.x_nm.min(b.x_nm);
                    let hi = a.x_nm.max(b.x_nm);
                    let start = xs.partition_point(|&x| x < lo);
                    let end = xs.partition_point(|&x| x <= hi);
                    for idx in start..end {
                        meter.visit().await;
                        let key = (observe(self.entry_end_horiz[&a.y_nm][idx]), a.y_nm);
                        self.entry_end_touched.insert(key);
                        if let Some(net) = wire_net {
                            self.entry_end_nets.entry(key).or_default().insert(net);
                        }
                    }
                }
            }
            while self.wire_path_buf.pop().is_some() {
                meter.visit().await;
                observe(());
            }
        }

        // Classify each entry in sheet order and emit entry-level findings.
        for entry in sheet.bus_entries.iter() {
            meter.visit().await;
            let entry = observe(entry);
            let end = entry.wire_end();
            let bus_key = (entry.at.x_nm, entry.at.y_nm);
            let group_len = self.point_groups.get(&bus_key).map_or(0, BTreeSet::len);
            let status = if group_len == 0 {
                buses::EntryStatus::OffBus
            } else if group_len > 1 {
                buses::EntryStatus::SeveralBuses
            } else if let Some(&group) = self.point_groups.get(&bus_key).and_then(BTreeSet::first) {
                let end_key = (end.x_nm, end.y_nm);
                if !self.entry_end_touched.contains(&end_key) {
                    buses::EntryStatus::Unconnected
                } else {
                    let net_count = self.entry_end_nets.get(&end_key).map_or(0, BTreeSet::len);
                    let mut net_cursor: Option<usize> = None;
                    loop {
                        let next_net = self.entry_end_nets.get(&end_key).and_then(|nets| match net_cursor {
                            None => nets.first().copied(),
                            Some(prev) => nets.range((Bound::Excluded(prev), Bound::Unbounded)).next().copied(),
                        });
                        let Some(net) = next_net else {
                            break;
                        };
                        net_cursor = Some(net);
                        meter.visit().await;
                        observe(net);
                        for name in net_names_work.net_names(net) {
                            meter.visit().await;
                            self.entry_names.insert(observe(name).clone());
                        }
                    }
                    if net_count > 1 {
                        buses::EntryStatus::SeveralNets
                    } else if self.entry_names.is_empty() {
                        buses::EntryStatus::Unlabeled
                    } else {
                        match self.group_status[group] {
                            buses::BusStatus::Unnamed => buses::EntryStatus::BusUnnamed,
                            buses::BusStatus::LabelConflict => buses::EntryStatus::BusConflict,
                            buses::BusStatus::Named => {
                                if let Some(&net) = self.entry_end_nets.get(&end_key).and_then(BTreeSet::first)
                                    && let Some(member_len) = self.member_nets[group].get(&net).map(Vec::len)
                                {
                                    for idx in 0..member_len {
                                        meter.visit().await;
                                        let member = observe(self.member_nets[group][&net][idx].clone());
                                        self.entry_matches.insert(member);
                                    }
                                }
                                match self.entry_matches.len() {
                                    0 => buses::EntryStatus::NotMember,
                                    1 => buses::EntryStatus::Connected,
                                    _ => buses::EntryStatus::Ambiguous,
                                }
                            }
                        }
                    }
                }
            } else {
                buses::EntryStatus::OffBus
            };
            if let Some((rule, severity)) = status.finding() {
                self.total_findings += 1;
                self.total_errors += usize::from(severity == "error");
                if self.findings.len() < buses::MAX_FINDINGS {
                    match status {
                        buses::EntryStatus::SeveralNets | buses::EntryStatus::NotMember => {
                            while let Some(name) = self.entry_names.pop_first() {
                                meter.visit().await;
                                self.entry_names_out.push(observe(name));
                            }
                        }
                        buses::EntryStatus::Ambiguous => {
                            while let Some(name) = self.entry_matches.pop_first() {
                                meter.visit().await;
                                self.entry_names_out.push(observe(name));
                            }
                        }
                        _ => {}
                    }
                    let id = entry.object_id();
                    let at = if matches!(status, buses::EntryStatus::OffBus | buses::EntryStatus::SeveralBuses) { entry.at } else { end };
                    self.findings.push(buses::Finding {
                        key: format!("{rule}/{id}"),
                        rule,
                        severity,
                        sheet: target,
                        object: id,
                        at,
                        names: std::mem::take(&mut self.entry_names_out),
                        message: None,
                    });
                } else {
                    self.truncated = true;
                }
            }
            while self.entry_names.pop_first().is_some() || self.entry_matches.pop_first().is_some() || self.entry_names_out.pop().is_some() {
                meter.visit().await;
                observe(());
            }
        }

        self.drain_sheet_scratch(meter).await;
    }

    pub(super) async fn evaluate(
        &mut self,
        project: &Project,
        contacts: &Contacts<'_>,
        net_names_work: &mut NetNamesWork,
        meter: &Meter,
    ) -> buses::Report {
        self.total_findings = 0;
        self.total_errors = 0;
        self.truncated = false;
        for si in 0..project.sheets.len() {
            meter.visit().await;
            let sheet = observe(&project.sheets[si]);
            if !sheet.buses.is_empty() || !sheet.bus_entries.is_empty() {
                self.evaluate_sheet(project, si, contacts, net_names_work, meter).await;
            }
        }
        buses::Report {
            total_findings: self.total_findings,
            total_errors: self.total_errors,
            truncated: self.truncated,
            findings: std::mem::take(&mut self.findings),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retire_one_drains_nested_bus_containers_one_entry_at_a_time() {
        const ENTRIES: usize = 32;
        let mut work = BusWork::default();
        let mut groups = BTreeSet::new();
        let mut first_set = BTreeSet::new();
        let mut member_map = BTreeMap::new();
        let mut members = Vec::with_capacity(ENTRIES);
        let mut labels = Vec::with_capacity(ENTRIES);
        let mut end_nets = BTreeSet::new();
        for i in 0..ENTRIES {
            groups.insert(i);
            first_set.insert(format!("D{i}"));
            members.push(format!("D{i}"));
            labels.push(format!("net-label-{i}"));
            end_nets.insert(i);
        }
        member_map.insert(0, members.clone());
        work.point_groups.insert((0, 0), groups);
        work.group_labels.push(labels.clone());
        for _ in 0..ENTRIES {
            work.group_width_conflict.push(buses::WidthConflict::default());
        }
        work.group_members.push(members);
        work.group_first_member_set.push(first_set);
        work.member_nets.push(member_map);
        work.entry_end_nets.insert((0, 0), end_nets);
        work.findings.push(buses::Finding {
            key: "bus_label_conflict/bus-1".into(),
            rule: "bus_label_conflict",
            severity: "error",
            sheet: SheetTarget { project: uuid::Uuid::nil(), sheet: uuid::Uuid::nil() },
            object: "bus-1".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            names: labels,
            message: None,
        });

        let mut steps = 0usize;
        while work.retire_one() {
            steps += 1;
        }
        assert_eq!(steps, ENTRIES * 8, "retire_one must pop each nested entry one at a time");
        assert!(work.point_groups.is_empty());
        assert!(work.group_labels.is_empty());
        assert!(work.group_width_conflict.is_empty());
        assert!(work.group_members.is_empty());
        assert!(work.group_first_member_set.is_empty());
        assert!(work.member_nets.is_empty());
        assert!(work.entry_end_nets.is_empty());
        assert!(work.findings.is_empty());
    }
}
