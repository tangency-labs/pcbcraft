//! Cooperative net-name conflict evaluation for [`super::ErcJob`].
//!
//! Conflict detail runs only for at least two distinct authored names (local labels, global
//! labels or power symbol terminals). Every loop over project- and net-sized collections yields
//! through `meter.visit().await`, and all working indexes and in-progress buffers live on
//! [`NetNamesWork`] so an interrupted or completed job retires them one entry at a time without
//! blocking interactive frames.

use super::{Contacts, Meter, observe, pin_position};
use crate::{
    Project, SheetTarget,
    erc::net_names,
    nets::{Anchor, AnchorKind, Network, State, display, numbering},
    schematic::{Point, Terminal, WireEndpoint, wiring::PinNumber},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
};
use uuid::Uuid;

type RailMarkers = BTreeMap<i64, Vec<(i64, WireEndpoint, i32)>>;
type DetailUses = BTreeMap<String, (usize, Vec<net_names::Placement>)>;

pub(super) fn pop_vec_map<K: Ord, V>(map: &mut BTreeMap<K, Vec<V>>) -> bool {
    let Some(mut entry) = map.first_entry() else {
        return false;
    };
    if entry.get_mut().pop().is_some() {
        if entry.get().is_empty() {
            entry.remove();
        }
        return true;
    }
    entry.remove();
    true
}

pub(super) fn pop_nested_vec<V>(vecs: &mut Vec<Vec<V>>) -> bool {
    let Some(last) = vecs.last_mut() else {
        return false;
    };
    if last.pop().is_some() {
        if last.is_empty() {
            vecs.pop();
        }
        return true;
    }
    vecs.pop();
    true
}

fn pop_btree_map_vec<K: Ord, V>(vecs: &mut Vec<BTreeMap<K, V>>) -> bool {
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

fn pop_network_entry(networks: &mut Vec<Network>) -> bool {
    let Some(last) = networks.last_mut() else {
        return false;
    };
    if last.anchors.pop_first().is_some() || last.names.pop_first().is_some() {
        if last.anchors.is_empty() && last.names.is_empty() {
            networks.pop();
        }
        return true;
    }
    networks.pop();
    true
}

fn pop_detail_use(map: &mut DetailUses) -> bool {
    let Some(mut entry) = map.first_entry() else {
        return false;
    };
    if entry.get_mut().1.pop().is_some() {
        if entry.get().1.is_empty() {
            entry.remove();
        }
        return true;
    }
    entry.remove();
    true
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

fn pop_finding(findings: &mut Vec<net_names::Finding>) -> bool {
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

#[derive(Default)]
pub(super) struct NetNamesWork {
    anchors: BTreeMap<WireEndpoint, (String, net_names::Placement)>,
    sheet_parents: BTreeMap<Uuid, Uuid>,
    endpoint_positions: BTreeMap<WireEndpoint, Point>,
    contacts: BTreeMap<(i64, i64), Vec<WireEndpoint>>,
    joined_contacts: BTreeSet<(i64, i64)>,
    route_xy: BTreeSet<(i64, i64, WireEndpoint)>,
    route_yx: BTreeSet<(i64, i64, WireEndpoint)>,
    vert_markers: RailMarkers,
    horiz_markers: RailMarkers,
    wire_path_buf: Vec<Point>,
    local_names: BTreeMap<String, WireEndpoint>,
    globals: BTreeMap<String, WireEndpoint>,
    endpoint_names: BTreeMap<WireEndpoint, (u8, String)>,
    adjacency: BTreeMap<WireEndpoint, Vec<WireEndpoint>>,
    by_point: BTreeMap<(i64, i64), WireEndpoint>,
    sheet_local: bool,
    logical: BTreeMap<(Option<Uuid>, u64, PinNumber), Vec<Terminal>>,
    current_logical: Vec<Terminal>,
    dfs_pending: Vec<WireEndpoint>,
    dfs_group: BTreeSet<Terminal>,
    dfs_points: BTreeSet<u64>,
    dfs_ports: BTreeSet<WireEndpoint>,
    dfs_group_out: Vec<Terminal>,
    dfs_points_out: Vec<u64>,
    dfs_ports_out: Vec<WireEndpoint>,
    net_name_scratch: BTreeSet<String>,
    net_names_out: Vec<String>,
    pub(super) nets: Vec<Vec<Terminal>>,
    interfaces: Vec<Vec<WireEndpoint>>,
    junctions: Vec<Vec<u64>>,
    by_terminal: BTreeMap<Terminal, usize>,
    by_junction: BTreeMap<u64, usize>,
    by_interface: BTreeMap<WireEndpoint, usize>,
    net_names: Vec<Vec<String>>,
    graph_built: bool,
    display_endpoints: BTreeMap<WireEndpoint, (Anchor, String)>,
    display_named: BTreeMap<WireEndpoint, String>,
    current_group: BTreeMap<Anchor, String>,
    current_network_anchors: BTreeSet<Anchor>,
    current_network_names: BTreeSet<String>,
    groups: Vec<BTreeMap<Anchor, String>>,
    pub(super) networks: Vec<Network>,
    used_numbers: BTreeSet<u32>,
    active_numbers: BTreeMap<Anchor, u32>,
    number_order: BTreeSet<(Option<Anchor>, usize)>,
    numbered: Vec<Option<u32>>,
    numbered_valid: bool,
    primaries: Vec<String>,
    paths: Vec<String>,
    digests: Vec<String>,
    fallback: Vec<bool>,
    primary_counts: BTreeMap<String, usize>,
    qualified_names: Vec<String>,
    qualify_groups: BTreeMap<String, Vec<usize>>,
    qualify_sort: BTreeSet<(String, usize)>,
    qualify_ordered: Vec<usize>,
    used_qualified: BTreeSet<String>,
    pub(super) display_names: Vec<Option<String>>,
    kept: BTreeSet<(String, usize)>,
    detail_counts: BTreeMap<String, usize>,
    detail_uses: DetailUses,
    detail_names: Vec<net_names::NameUse>,
    findings: Vec<net_names::Finding>,
}

impl NetNamesWork {
    fn ensure_node(&mut self, node: WireEndpoint) {
        self.adjacency.entry(node).or_default();
    }

    fn link(&mut self, from: WireEndpoint, to: WireEndpoint) {
        self.adjacency.entry(from).or_default().push(to);
        self.adjacency.entry(to).or_default().push(from);
    }

    pub(super) fn retire_one(&mut self) -> bool {
        self.anchors.pop_first().is_some()
            || self.sheet_parents.pop_first().is_some()
            || self.endpoint_positions.pop_first().is_some()
            || pop_vec_map(&mut self.contacts)
            || self.joined_contacts.pop_first().is_some()
            || self.route_xy.pop_first().is_some()
            || self.route_yx.pop_first().is_some()
            || pop_vec_map(&mut self.vert_markers)
            || pop_vec_map(&mut self.horiz_markers)
            || self.wire_path_buf.pop().is_some()
            || self.local_names.pop_first().is_some()
            || self.globals.pop_first().is_some()
            || self.endpoint_names.pop_first().is_some()
            || pop_vec_map(&mut self.adjacency)
            || self.by_point.pop_first().is_some()
            || pop_vec_map(&mut self.logical)
            || self.current_logical.pop().is_some()
            || self.dfs_pending.pop().is_some()
            || self.dfs_group.pop_first().is_some()
            || self.dfs_points.pop_first().is_some()
            || self.dfs_ports.pop_first().is_some()
            || self.dfs_group_out.pop().is_some()
            || self.dfs_points_out.pop().is_some()
            || self.dfs_ports_out.pop().is_some()
            || self.net_name_scratch.pop_first().is_some()
            || self.net_names_out.pop().is_some()
            || pop_nested_vec(&mut self.nets)
            || pop_nested_vec(&mut self.interfaces)
            || pop_nested_vec(&mut self.junctions)
            || self.by_terminal.pop_first().is_some()
            || self.by_junction.pop_first().is_some()
            || self.by_interface.pop_first().is_some()
            || pop_nested_vec(&mut self.net_names)
            || self.display_endpoints.pop_first().is_some()
            || self.display_named.pop_first().is_some()
            || self.current_group.pop_first().is_some()
            || self.current_network_anchors.pop_first().is_some()
            || self.current_network_names.pop_first().is_some()
            || pop_btree_map_vec(&mut self.groups)
            || pop_network_entry(&mut self.networks)
            || self.used_numbers.pop_first().is_some()
            || self.active_numbers.pop_first().is_some()
            || self.number_order.pop_first().is_some()
            || self.numbered.pop().is_some()
            || self.primaries.pop().is_some()
            || self.paths.pop().is_some()
            || self.digests.pop().is_some()
            || self.fallback.pop().is_some()
            || self.primary_counts.pop_first().is_some()
            || self.qualified_names.pop().is_some()
            || pop_vec_map(&mut self.qualify_groups)
            || self.qualify_sort.pop_first().is_some()
            || self.qualify_ordered.pop().is_some()
            || self.used_qualified.pop_first().is_some()
            || self.display_names.pop().is_some()
            || self.kept.pop_first().is_some()
            || self.detail_counts.pop_first().is_some()
            || pop_detail_use(&mut self.detail_uses)
            || pop_name_use(&mut self.detail_names)
            || pop_finding(&mut self.findings)
    }

    async fn link_marker(&mut self, end: WireEndpoint, name: &str, at: Point, global: bool, meter: &Meter) {
        self.ensure_node(end);
        self.endpoint_names.insert(end, (u8::from(!global), name.to_owned()));
        if let Some(previous) = self.local_names.insert(name.to_owned(), end) {
            self.link(previous, end);
        }
        if global
            && !self.sheet_local
            && let Some(previous) = self.globals.insert(name.to_owned(), end)
        {
            self.link(previous, end);
        }
        let key = (at.x_nm, at.y_nm);
        if !self.joined_contacts.insert(key) {
            return;
        }
        self.route_marker(at, end);
        let contact_len = self.contacts.get(&key).map_or(0, Vec::len);
        let mut prev = end;
        for i in 0..contact_len {
            meter.visit().await;
            let other = observe(self.contacts[&key][i]);
            if other != end {
                self.link(prev, other);
                prev = other;
            }
        }
    }

    // Keep coincident ports separate until a wire covers their coordinate. The rail
    // sweep then links the whole covered range, including equal-coordinate entries.
    fn route_marker(&mut self, at: Point, end: WireEndpoint) {
        self.route_xy.insert((at.x_nm, at.y_nm, end));
        self.route_yx.insert((at.y_nm, at.x_nm, end));
    }

    fn link_rail_leg(rail_map: &mut RailMarkers, rail: i64, lo: i64, hi: i64) -> Option<WireEndpoint> {
        let markers = rail_map.get_mut(&rail)?;
        let a = markers.partition_point(|&(coord, _, _)| coord < lo);
        let b = markers.partition_point(|&(coord, _, _)| coord <= hi);
        if a >= b {
            return None;
        }
        if a + 1 < b {
            markers[b - 1].2 += 1;
            markers[a].2 -= 1;
        }
        Some(markers[a].1)
    }

    fn sheet_path(&self, project: &Project, contacts: &Contacts<'_>, mut sheet: Uuid) -> String {
        let mut segments = Vec::new();
        while let Some(&idx) = contacts.sheets.get(&sheet) {
            segments.push(display::token(&project.sheets[idx].sheet_name));
            let Some(&parent) = self.sheet_parents.get(&sheet) else { break };
            sheet = parent;
        }
        segments.reverse();
        segments.join("/")
    }

    pub(super) fn net_of(&self, endpoint: WireEndpoint) -> Option<usize> {
        match endpoint {
            WireEndpoint::Terminal(pin) => self.by_terminal.get(&pin).copied(),
            WireEndpoint::Junction(id) => self.by_junction.get(&id).copied(),
            _ => self.by_interface.get(&endpoint).copied(),
        }
    }

    pub(super) fn net_names(&self, index: usize) -> &[String] {
        self.net_names.get(index).map_or(&[], Vec::as_slice)
    }

    pub(super) async fn build_local(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) {
        self.sheet_local = true;
        self.ensure_graph(project, contacts, meter).await;
    }

    pub(super) async fn ensure_graph(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) {
        if !self.graph_built {
            self.build_graph(project, contacts, meter).await;
            self.graph_built = true;
        }
    }

    async fn build_graph(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) {
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for wire in sheet.wires.iter() {
                meter.visit().await;
                let [from, to] = observe(wire).endpoints();
                self.link(from, to);
            }
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                self.sheet_parents.insert(observe(block).child, sheet.sheet_id);
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                for pin in symbol.unit_definition().pins() {
                    meter.visit().await;
                    let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                    let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, number));
                    let at = pin_position(symbol, pin.offset);
                    self.endpoint_positions.insert(end, at);
                    self.contacts.entry((at.x_nm, at.y_nm)).or_default().push(end);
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
                self.contacts.entry((label.at.x_nm, label.at.y_nm)).or_default().push(end);
                let source = if label.style.global() { net_names::Source::Global } else { net_names::Source::Local };
                let placement = net_names::Placement { source, sheet: sheet_target, object: label.object_id(), at: label.at };
                let resolved = contacts.expressions.get(sheet_target, &label.name).into_owned();
                self.anchors.insert(end, (resolved, placement));
            }
            for label in sheet.labels.iter() {
                meter.visit().await;
                let label = observe(label);
                let end = WireEndpoint::Label(label.id);
                self.route_marker(label.at, end);
                self.endpoint_positions.insert(end, label.at);
                let key = (label.at.x_nm, label.at.y_nm);
                let contact_len = self.contacts.get(&key).map_or(0, Vec::len);
                for i in 0..contact_len {
                    meter.visit().await;
                    let other = observe(self.contacts[&key][i]);
                    if matches!(other, WireEndpoint::Terminal(_)) {
                        self.link(end, other);
                    }
                }
                self.contacts.entry(key).or_default().push(end);
                self.ensure_node(end);
                let resolved = contacts.expressions.get(sheet_target, &label.name).into_owned();
                self.endpoint_names.insert(end, (1, resolved.clone()));
                if let Some(previous) = self.local_names.insert(resolved, end) {
                    self.link(previous, end);
                }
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
                    self.contacts.entry((pin.at.x_nm, pin.at.y_nm)).or_default().push(end);
                    if !self.sheet_local {
                        self.link(end, WireEndpoint::Label(pin.label.id));
                    }
                }
            }
            for (&id, &at) in sheet.junctions.iter() {
                meter.visit().await;
                self.endpoint_positions.insert(WireEndpoint::Junction(observe(id)), at);
            }
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                let label = observe(label);
                if !label.style.contact() {
                    continue;
                }
                let resolved = contacts.expressions.get(sheet_target, &label.name);
                self.link_marker(WireEndpoint::NetLabel(label.id), &resolved, label.at, label.style.global(), meter).await;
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
                let at = pin_position(symbol, pin.offset);
                let resolved = contacts.expressions.get(sheet_target, component.value());
                self.anchors.insert(
                    end,
                    (
                        resolved.clone().into_owned(),
                        net_names::Placement { source: net_names::Source::Power, sheet: sheet_target, object: symbol.id(), at },
                    ),
                );
                self.link_marker(end, &resolved, at, true, meter).await;
            }
            while self.joined_contacts.pop_first().is_some() {
                meter.visit().await;
            }
            while let Some((x, y, rep)) = self.route_xy.pop_first() {
                meter.visit().await;
                self.vert_markers.entry(x).or_default().push((y, observe(rep), 0));
            }
            while let Some((y, x, rep)) = self.route_yx.pop_first() {
                meter.visit().await;
                self.horiz_markers.entry(y).or_default().push((x, observe(rep), 0));
            }
            if !self.vert_markers.is_empty() {
                for wire in sheet.wires.iter() {
                    meter.visit().await;
                    let wire = observe(wire);
                    let [Some(from), Some(to)] = wire.endpoints().map(|end| self.endpoint_positions.get(&end).copied()) else {
                        continue;
                    };
                    self.wire_path_buf = crate::wire::wire_path(wire, from, to);
                    let target = wire.endpoints()[0];
                    if let Some(&first) = self.wire_path_buf.first()
                        && let Some(rep) = Self::link_rail_leg(&mut self.vert_markers, first.x_nm, first.y_nm, first.y_nm)
                    {
                        self.link(target, rep);
                    }
                    let leg_count = self.wire_path_buf.len().saturating_sub(1);
                    for i in 0..leg_count {
                        meter.visit().await;
                        let a = observe(self.wire_path_buf[i]);
                        let b = self.wire_path_buf[i + 1];
                        if a.x_nm == b.x_nm
                            && let Some(rep) = Self::link_rail_leg(&mut self.vert_markers, a.x_nm, a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm))
                        {
                            self.link(target, rep);
                        }
                        if a.y_nm == b.y_nm
                            && let Some(rep) = Self::link_rail_leg(&mut self.horiz_markers, a.y_nm, a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm))
                        {
                            self.link(target, rep);
                        }
                    }
                    while self.wire_path_buf.pop().is_some() {
                        meter.visit().await;
                        observe(());
                    }
                }
                while let Some(&x) = self.vert_markers.keys().next() {
                    let mut cover = 0i32;
                    loop {
                        let popped = self.vert_markers.get_mut(&x).and_then(Vec::pop);
                        let Some((_, rep, delta)) = popped else {
                            self.vert_markers.remove(&x);
                            break;
                        };
                        meter.visit().await;
                        observe(rep);
                        cover += delta;
                        if cover > 0
                            && let Some(&(_, prev_rep, _)) = self.vert_markers.get(&x).and_then(|v| v.last())
                        {
                            self.link(rep, prev_rep);
                        }
                    }
                }
                while let Some(&y) = self.horiz_markers.keys().next() {
                    let mut cover = 0i32;
                    loop {
                        let popped = self.horiz_markers.get_mut(&y).and_then(Vec::pop);
                        let Some((_, rep, delta)) = popped else {
                            self.horiz_markers.remove(&y);
                            break;
                        };
                        meter.visit().await;
                        observe(rep);
                        cover += delta;
                        if cover > 0
                            && let Some(&(_, prev_rep, _)) = self.horiz_markers.get(&y).and_then(|v| v.last())
                        {
                            self.link(rep, prev_rep);
                        }
                    }
                }
            }
            while self.endpoint_positions.pop_first().is_some() || pop_vec_map(&mut self.contacts) || self.local_names.pop_first().is_some() {
                meter.visit().await;
                observe(());
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                let symbol = observe(symbol);
                if symbol.definition.format_version >= 7 {
                    for pin in symbol.unit_definition().pins() {
                        meter.visit().await;
                        let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                        let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, number));
                        let key = (pin.offset.x_nm, pin.offset.y_nm);
                        if let Some(first) = self.by_point.insert(key, end) {
                            self.link(first, end);
                        }
                    }
                    while self.by_point.pop_first().is_some() {
                        meter.visit().await;
                        observe(());
                    }
                }
                if symbol.definition.units.len() > 1 {
                    for pin in symbol.unit_definition().pins() {
                        meter.visit().await;
                        let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                        self.logical
                            .entry((self.sheet_local.then_some(sheet.sheet_id), symbol.component, number))
                            .or_default()
                            .push(Terminal::with_number(symbol.ordinal, number));
                    }
                }
            }
        }
        while let Some((_, terminals)) = self.logical.pop_first() {
            meter.visit().await;
            self.current_logical = terminals;
            let mut wired = false;
            for &pin in &self.current_logical {
                meter.visit().await;
                if self.adjacency.contains_key(&WireEndpoint::Terminal(observe(pin))) {
                    wired = true;
                    break;
                }
            }
            if wired {
                let len = self.current_logical.len();
                for i in 1..len {
                    meter.visit().await;
                    let a = observe(self.current_logical[i - 1]);
                    let b = self.current_logical[i];
                    self.link(WireEndpoint::Terminal(a), WireEndpoint::Terminal(b));
                }
            }
            while self.current_logical.pop().is_some() {
                meter.visit().await;
                observe(());
            }
        }
        while let Some((&first, _)) = self.adjacency.first_key_value() {
            meter.visit().await;
            self.dfs_pending.push(first);
            while let Some(endpoint) = self.dfs_pending.pop() {
                meter.visit().await;
                let endpoint = observe(endpoint);
                if !self.adjacency.contains_key(&endpoint) {
                    continue;
                }
                match endpoint {
                    WireEndpoint::Terminal(terminal) => {
                        self.dfs_group.insert(terminal);
                    }
                    WireEndpoint::NetLabel(_) | WireEndpoint::Label(_) | WireEndpoint::SheetPin(_) => {
                        self.dfs_ports.insert(endpoint);
                    }
                    WireEndpoint::Junction(id) => {
                        self.dfs_points.insert(id);
                    }
                }
                while let Some(neighbor) = self.adjacency.get_mut(&endpoint).and_then(Vec::pop) {
                    meter.visit().await;
                    let neighbor = observe(neighbor);
                    if neighbor != endpoint && self.adjacency.contains_key(&neighbor) {
                        self.dfs_pending.push(neighbor);
                    }
                }
                self.adjacency.remove(&endpoint);
            }
            let net_index = self.nets.len();
            while let Some(terminal) = self.dfs_group.pop_first() {
                meter.visit().await;
                self.by_terminal.insert(observe(terminal), net_index);
                self.dfs_group_out.push(terminal);
            }
            while let Some(id) = self.dfs_points.pop_first() {
                meter.visit().await;
                self.by_junction.insert(observe(id), net_index);
                self.dfs_points_out.push(id);
            }
            while let Some(port) = self.dfs_ports.pop_first() {
                meter.visit().await;
                self.by_interface.insert(observe(port), net_index);
                self.dfs_ports_out.push(port);
            }
            let group = std::mem::take(&mut self.dfs_group_out);
            let points = std::mem::take(&mut self.dfs_points_out);
            let ports = std::mem::take(&mut self.dfs_ports_out);
            self.nets.push(group);
            self.junctions.push(points);
            self.interfaces.push(ports);
        }
        for index in 0..self.nets.len() {
            meter.visit().await;
            let port_len = self.interfaces[index].len();
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                if let Some((_, name)) = self.endpoint_names.get(&end) {
                    self.net_name_scratch.insert(name.clone());
                }
            }
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                if let Some((_, name)) = self.endpoint_names.get(&end) {
                    self.net_name_scratch.insert(name.clone());
                }
            }
            while let Some(name) = self.net_name_scratch.pop_first() {
                meter.visit().await;
                self.net_names_out.push(observe(name));
            }
            let names = std::mem::take(&mut self.net_names_out);
            self.net_names.push(names);
        }
    }

    async fn plan_numbers(&mut self, project: &Project, meter: &Meter) {
        self.numbered_valid = false;
        let mut ok = true;
        for record in project.net_registry.records.iter() {
            meter.visit().await;
            if let Some(number) = observe(record).generated_number
                && (number == 0 || !self.used_numbers.insert(number))
            {
                ok = false;
                break;
            }
        }
        if !ok {
            return;
        }
        let mut last = self.used_numbers.last().copied().unwrap_or(0);
        for record in project.net_registry.records.iter() {
            meter.visit().await;
            let record = observe(record);
            let number = match record.generated_number {
                Some(number) => number,
                None => match numbering::allocate(&mut last) {
                    Ok(number) => number,
                    Err(_) => return,
                },
            };
            if matches!(record.state, State::Active {}) {
                self.active_numbers.insert(record.primary.clone(), number);
            }
        }
        for index in 0..self.networks.len() {
            meter.visit().await;
            observe(index);
            self.numbered.push(None);
            if self.networks[index].meaningful() {
                self.number_order.insert((self.networks[index].anchors.first().cloned(), index));
            }
        }
        while let Some((_, index)) = self.number_order.pop_first() {
            meter.visit().await;
            let index = observe(index);
            let mut existing = None;
            for anchor in &self.networks[index].anchors {
                meter.visit().await;
                if let Some(&number) = self.active_numbers.get(observe(anchor)) {
                    existing = Some(number);
                    break;
                }
            }
            let number = match existing {
                Some(number) => number,
                None => match numbering::allocate(&mut last) {
                    Ok(number) => number,
                    Err(_) => return,
                },
            };
            self.numbered[index] = Some(number);
        }
        self.numbered_valid = true;
    }

    pub(super) async fn assign_display_names(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) {
        if !self.display_names.is_empty() {
            return;
        }
        let scope = project.net_scope();
        let project_id = project.id();
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            let occ_id = project.occurrence_id(sheet);
            let sheet_path = self.sheet_path(project, contacts, sheet.sheet_id);
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                let label = observe(label);
                if !label.style.contact() {
                    continue;
                }
                let end = WireEndpoint::NetLabel(label.id);
                self.display_named.insert(end, contacts.expressions.get(sheet_target, &label.name).into_owned());
                self.display_endpoints.entry(end).or_insert_with(|| {
                    (
                        Anchor { kind: AnchorKind::Label, project: project_id, scope, occurrence: occ_id, object: label.id, terminal: String::new() },
                        sheet_path.clone(),
                    )
                });
            }
            for label in sheet.labels.iter() {
                meter.visit().await;
                let label = observe(label);
                let end = WireEndpoint::Label(label.id);
                self.display_named.insert(end, contacts.expressions.get(sheet_target, &label.name).into_owned());
                self.display_endpoints.entry(end).or_insert_with(|| {
                    (
                        Anchor { kind: AnchorKind::Port, project: project_id, scope, occurrence: occ_id, object: label.id, terminal: String::new() },
                        sheet_path.clone(),
                    )
                });
            }
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                let symbol = observe(symbol);
                let has_component = project.components.contains_key(&symbol.component);
                let power_pin = symbol.definition.power_terminal().and_then(|num| symbol.unit_definition().pin_index(num));
                if let Some(index) = power_pin
                    && let Some(component) = project.components.get(&symbol.component)
                {
                    let pin = &symbol.unit_definition().pins()[index];
                    if let Some(pin_number) = PinNumber::new(&pin.number) {
                        self.display_named.insert(
                            WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, pin_number)),
                            contacts.expressions.get(sheet_target, component.value()).into_owned(),
                        );
                    }
                }
                if !has_component {
                    continue;
                }
                for pin in symbol.unit_definition().pins() {
                    meter.visit().await;
                    let Some(pin_number) = PinNumber::new(&observe(pin).number) else { continue };
                    let terminal = Terminal::with_number(symbol.ordinal, pin_number);
                    if !self.by_terminal.contains_key(&terminal) {
                        continue;
                    }
                    let anchor = Anchor {
                        kind: AnchorKind::Terminal,
                        project: project_id,
                        scope,
                        occurrence: Uuid::nil(),
                        object: symbol.component,
                        terminal: pin.number.clone(),
                    };
                    self.display_endpoints.insert(WireEndpoint::Terminal(terminal), (anchor, sheet_path.clone()));
                }
            }
            for &id in sheet.junctions.keys() {
                meter.visit().await;
                let end = WireEndpoint::Junction(observe(id));
                self.display_endpoints.entry(end).or_insert_with(|| {
                    (
                        Anchor { kind: AnchorKind::Junction, project: project_id, scope, occurrence: occ_id, object: id, terminal: String::new() },
                        sheet_path.clone(),
                    )
                });
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for label in sheet.labels.iter() {
                meter.visit().await;
                let id = observe(label).id;
                if let Some(port) = self.display_endpoints.get(&WireEndpoint::Label(id)).cloned() {
                    self.display_endpoints.insert(WireEndpoint::SheetPin(id), port);
                }
            }
        }
        for index in 0..self.nets.len() {
            meter.visit().await;
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                if let Some((anchor, path)) = self.display_endpoints.get(&end) {
                    self.current_group
                        .entry(anchor.clone())
                        .and_modify(|current| {
                            if path < current {
                                *current = path.clone();
                            }
                        })
                        .or_insert_with(|| path.clone());
                }
            }
            let port_len = self.interfaces[index].len();
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                if let Some((anchor, path)) = self.display_endpoints.get(&end) {
                    self.current_group
                        .entry(anchor.clone())
                        .and_modify(|current| {
                            if path < current {
                                *current = path.clone();
                            }
                        })
                        .or_insert_with(|| path.clone());
                }
            }
            let junc_len = self.junctions[index].len();
            for i in 0..junc_len {
                meter.visit().await;
                let end = WireEndpoint::Junction(observe(self.junctions[index][i]));
                if let Some((anchor, path)) = self.display_endpoints.get(&end) {
                    self.current_group
                        .entry(anchor.clone())
                        .and_modify(|current| {
                            if path < current {
                                *current = path.clone();
                            }
                        })
                        .or_insert_with(|| path.clone());
                }
            }
            let group = std::mem::take(&mut self.current_group);
            self.groups.push(group);
            for anchor in self.groups[index].keys() {
                meter.visit().await;
                let anchor = observe(anchor);
                if anchor.kind != AnchorKind::Junction {
                    self.current_network_anchors.insert(anchor.clone());
                }
            }
            for name in &self.net_names[index] {
                meter.visit().await;
                self.current_network_names.insert(observe(name).clone());
            }
            let network =
                Network { anchors: std::mem::take(&mut self.current_network_anchors), names: std::mem::take(&mut self.current_network_names) };
            self.networks.push(network);
        }
        self.plan_numbers(project, meter).await;
        for index in 0..self.groups.len() {
            meter.visit().await;
            observe(index);
            let number = if self.numbered_valid { self.numbered[index] } else { None };
            let is_fallback = self.net_names[index].is_empty() && number.is_none();
            self.fallback.push(is_fallback);
            let name = self.net_names[index].first().cloned().or_else(|| number.map(numbering::name)).unwrap_or_else(|| "Unconnected".into());
            let mut named_anchor: Option<Anchor> = None;
            if let Some(first_name) = self.net_names[index].first().cloned() {
                let term_len = self.nets[index].len();
                for i in 0..term_len {
                    meter.visit().await;
                    let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                    if self.display_named.get(&end).map(String::as_str) == Some(first_name.as_str())
                        && let Some((anchor, _)) = self.display_endpoints.get(&end)
                    {
                        named_anchor = Some(match named_anchor {
                            None => anchor.clone(),
                            Some(current) => std::cmp::min(current, anchor.clone()),
                        });
                    }
                }
                let port_len = self.interfaces[index].len();
                for i in 0..port_len {
                    meter.visit().await;
                    let end = observe(self.interfaces[index][i]);
                    if self.display_named.get(&end).map(String::as_str) == Some(first_name.as_str())
                        && let Some((anchor, _)) = self.display_endpoints.get(&end)
                    {
                        named_anchor = Some(match named_anchor {
                            None => anchor.clone(),
                            Some(current) => std::cmp::min(current, anchor.clone()),
                        });
                    }
                }
            }
            let mut terminal: Option<Anchor> = None;
            if named_anchor.is_none() {
                for anchor in self.groups[index].keys() {
                    meter.visit().await;
                    let anchor = observe(anchor);
                    if anchor.kind == AnchorKind::Terminal && project.components.contains_key(&anchor.object) {
                        terminal = Some(anchor.clone());
                        break;
                    }
                }
            }
            let anchors = &self.groups[index];
            let selected = named_anchor.as_ref().or(terminal.as_ref()).or_else(|| anchors.keys().next());
            let generated = self.net_names[index].is_empty() && number.is_some();
            self.paths.push(if generated { "Generated".into() } else { selected.and_then(|key| anchors.get(key)).cloned().unwrap_or_default() });
            let address = if generated {
                format!("{project_id}:{}", number.unwrap_or_default()).into_bytes()
            } else {
                anchors.keys().next().and_then(|anchor| anchor.canonical_key().ok()).unwrap_or_default()
            };
            self.digests.push(format!("{:x}", Sha256::digest(address)));
            self.primaries.push(name);
        }
        for index in 0..self.primaries.len() {
            meter.visit().await;
            if !self.fallback[observe(index)] {
                *self.primary_counts.entry(self.primaries[index].clone()).or_default() += 1;
            }
        }
        for index in 0..self.primaries.len() {
            meter.visit().await;
            let qualified = if !self.fallback[observe(index)] && self.primary_counts[&self.primaries[index]] > 1 {
                format!("{}::{}", self.paths[index], self.primaries[index])
            } else {
                self.primaries[index].clone()
            };
            if !self.fallback[index] {
                self.qualify_groups.entry(qualified.clone()).or_default().push(index);
            }
            self.qualified_names.push(qualified);
        }
        let mut cursor: Option<String> = None;
        loop {
            let next_name = match cursor.as_deref() {
                None => self.qualify_groups.keys().next().cloned(),
                Some(prev) => self.qualify_groups.range::<str, _>((Bound::Excluded(prev), Bound::Unbounded)).next().map(|(k, _)| k.clone()),
            };
            let Some(name) = next_name else {
                break;
            };
            cursor = Some(name.clone());
            meter.visit().await;
            observe(name.as_str());
            let group_len = self.qualify_groups[&name].len();
            if group_len < 2 {
                continue;
            }
            for i in 0..group_len {
                meter.visit().await;
                let idx = observe(self.qualify_groups[&name][i]);
                self.qualify_sort.insert((self.digests[idx].clone(), idx));
            }
            while let Some((_, idx)) = self.qualify_sort.pop_first() {
                meter.visit().await;
                self.qualify_ordered.push(observe(idx));
            }
            let ordered_len = self.qualify_ordered.len();
            for position in 0..ordered_len {
                meter.visit().await;
                let index = observe(self.qualify_ordered[position]);
                let prev = position.checked_sub(1).and_then(|i| self.qualify_ordered.get(i)).copied();
                let next = self.qualify_ordered.get(position + 1).copied();
                let mut length = 8;
                let candidate = loop {
                    let candidate = format!("{name}~{}", &self.digests[index][..length]);
                    let shared_prefix = prev.into_iter().chain(next).any(|other| self.digests[other][..length] == self.digests[index][..length]);
                    if length == 64 || (!shared_prefix && !self.qualify_groups.contains_key(&candidate) && !self.used_qualified.contains(&candidate))
                    {
                        break candidate;
                    }
                    length += 2;
                };
                self.used_qualified.insert(candidate.clone());
                self.qualified_names[index] = candidate;
            }
            while self.qualify_ordered.pop().is_some() {
                meter.visit().await;
                observe(());
            }
        }
        for index in 0..self.qualified_names.len() {
            meter.visit().await;
            let name = (!self.fallback[observe(index)]).then(|| self.qualified_names[index].clone());
            self.display_names.push(name);
        }
    }

    fn names_for(&self, index: usize) -> (&str, &str) {
        let resolved = self.net_names.get(index).and_then(|names| names.first()).map_or("", String::as_str);
        let net = self.display_names.get(index).and_then(Option::as_deref).unwrap_or(resolved);
        (resolved, net)
    }

    pub(super) async fn evaluate(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) -> net_names::Report {
        if !contacts.multiple_authored {
            return net_names::Report::default();
        }
        self.ensure_graph(project, contacts, meter).await;
        self.assign_display_names(project, contacts, meter).await;
        let mut total_findings = 0;
        for index in 0..self.nets.len() {
            meter.visit().await;
            let mut first: Option<String> = None;
            let mut conflicted = false;
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                let Some((name, _)) = self.anchors.get(&end) else { continue };
                if first.as_deref().is_some_and(|prev| prev != name) {
                    conflicted = true;
                    break;
                }
                if first.is_none() {
                    first = Some(name.clone());
                }
            }
            if !conflicted {
                let port_len = self.interfaces[index].len();
                for i in 0..port_len {
                    meter.visit().await;
                    let end = observe(self.interfaces[index][i]);
                    let Some((name, _)) = self.anchors.get(&end) else { continue };
                    if first.as_deref().is_some_and(|prev| prev != name) {
                        conflicted = true;
                        break;
                    }
                    if first.is_none() {
                        first = Some(name.clone());
                    }
                }
            }
            if conflicted {
                total_findings += 1;
                let (_, net) = self.names_for(index);
                let key = format!("{}/{}", net_names::MULTIPLE_NAMES, display::token(net));
                self.kept.insert((key, index));
                if self.kept.len() > net_names::MAX_FINDINGS {
                    self.kept.pop_last();
                }
            }
        }
        let mut truncated = total_findings > self.kept.len();
        while let Some((key, index)) = self.kept.pop_first() {
            meter.visit().await;
            observe(index);
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                if let Some((name, _)) = self.anchors.get(&end) {
                    *self.detail_counts.entry(name.clone()).or_default() += 1;
                }
            }
            let port_len = self.interfaces[index].len();
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                if let Some((name, _)) = self.anchors.get(&end) {
                    *self.detail_counts.entry(name.clone()).or_default() += 1;
                }
            }
            let total_names = self.detail_counts.len();
            truncated |= total_names > net_names::MAX_NAMES;
            while let Some((name, count)) = self.detail_counts.pop_first() {
                meter.visit().await;
                observe(count);
                if self.detail_uses.len() < net_names::MAX_NAMES {
                    self.detail_uses.insert(name, (count, Vec::new()));
                }
            }
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                let Some((name, placement)) = self.anchors.get(&end) else { continue };
                let Some((_, placements)) = self.detail_uses.get_mut(name.as_str()) else { continue };
                let pos = placements.partition_point(|other| net_names::placement_key(other) <= net_names::placement_key(placement));
                if pos < net_names::MAX_PLACEMENTS {
                    if placements.len() == net_names::MAX_PLACEMENTS {
                        placements.pop();
                    }
                    placements.insert(pos, placement.clone());
                }
            }
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                let Some((name, placement)) = self.anchors.get(&end) else { continue };
                let Some((_, placements)) = self.detail_uses.get_mut(name.as_str()) else { continue };
                let pos = placements.partition_point(|other| net_names::placement_key(other) <= net_names::placement_key(placement));
                if pos < net_names::MAX_PLACEMENTS {
                    if placements.len() == net_names::MAX_PLACEMENTS {
                        placements.pop();
                    }
                    placements.insert(pos, placement.clone());
                }
            }
            while let Some((name, (total_placements, placements))) = self.detail_uses.pop_first() {
                meter.visit().await;
                observe(total_placements);
                truncated |= total_placements > placements.len();
                self.detail_names.push(net_names::NameUse { name, placements, total_placements });
            }
            let names = std::mem::take(&mut self.detail_names);
            meter.note_name_detail();
            let (resolved_name, net) = self.names_for(index);
            self.findings.push(net_names::Finding {
                key,
                rule: net_names::MULTIPLE_NAMES,
                severity: "warning",
                net: net.to_owned(),
                resolved_name: resolved_name.to_owned(),
                resolution: net_names::RESOLUTION,
                names,
                total_names,
            });
        }
        net_names::Report { findings: std::mem::take(&mut self.findings), total_findings, truncated }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nets::{Scope, ScopeKind};

    fn test_anchor(id: u64) -> Anchor {
        Anchor {
            kind: AnchorKind::Label,
            project: Uuid::nil(),
            scope: Scope { kind: ScopeKind::Schematic, id: Uuid::nil() },
            occurrence: Uuid::nil(),
            object: id,
            terminal: String::new(),
        }
    }

    #[test]
    fn retire_one_drains_nested_wide_net_containers_one_entry_at_a_time() {
        const ENTRIES: usize = 64;
        let mut work = NetNamesWork::default();
        let mut group = BTreeMap::new();
        let mut network = Network { anchors: BTreeSet::new(), names: BTreeSet::new() };
        let mut names = Vec::with_capacity(ENTRIES);
        let mut qualify = Vec::with_capacity(ENTRIES);
        for i in 0..ENTRIES {
            let anchor = test_anchor(i as u64 + 1);
            group.insert(anchor.clone(), format!("Root/{i}"));
            network.anchors.insert(anchor);
            network.names.insert(format!("N{i:03}"));
            names.push(format!("N{i:03}"));
            qualify.push(i);
        }
        work.groups.push(group);
        work.networks.push(network);
        work.net_names.push(names);
        work.qualify_groups.insert("Root::GND".into(), qualify);

        let mut steps = 0usize;
        while work.retire_one() {
            steps += 1;
        }
        assert_eq!(steps, ENTRIES * 5, "retire_one must pop each entry from groups, network anchors/names, net_names and qualify_groups");
        assert!(work.groups.is_empty());
        assert!(work.networks.is_empty());
        assert!(work.net_names.is_empty());
        assert!(work.qualify_groups.is_empty());
    }
}
