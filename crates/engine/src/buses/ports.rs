//! A bus pin has one geometric anchor but no scalar electrical identity.
//! Resolve port chains before constructing Connectivity, so a pass-through
//! sheet needs neither a dummy pin nor a local label per member.
use super::*;

/// Each port has a separate path per scalar net. A narrower port between
/// two wider buses must never carry its siblings through to the far side.
#[derive(Default)]
struct Paths {
    slots: BTreeMap<u64, BTreeMap<String, usize>>,
    parent: Vec<usize>,
    contacts: Vec<(usize, WireEndpoint)>,
}

impl Paths {
    /// A hierarchical label and its parent pin share an ID. On one valid
    /// trunk, join only the full member names present on both ports.
    fn attach(&mut self, view: &Project, label: &hierarchy::Label, local: &BTreeMap<String, WireEndpoint>, trunk: &mut BTreeMap<String, usize>) {
        let slots = self.slots.entry(label.id).or_insert_with(|| {
            view.port_declaration(label)
                .unwrap_or_default()
                .members
                .into_iter()
                .map(|name| {
                    let slot = self.parent.len();
                    self.parent.push(slot);
                    (name, slot)
                })
                .collect()
        });
        for (name, &slot) in slots.iter() {
            if let Some(&end) = local.get(name) {
                self.contacts.push((slot, end));
            }
            if let Some(&other) = trunk.get(name) {
                let (a, b) = (root(&mut self.parent, slot), root(&mut self.parent, other));
                self.parent[a.max(b)] = a.min(b);
            } else {
                trunk.insert(name.clone(), slot);
            }
        }
    }

    /// Join contacts through their per-member paths. Only inspection needs
    /// a reverse lookup of the real contact for each port on the viewed sheet.
    fn resolve(&mut self, mut link: impl FnMut([WireEndpoint; 2])) -> BTreeMap<usize, WireEndpoint> {
        let mut heads = BTreeMap::new();
        for &(slot, end) in &self.contacts {
            if let Some(previous) = heads.insert(root(&mut self.parent, slot), end)
                && previous != end
            {
                link([previous, end]);
            }
        }
        heads
    }
}

/// A narrower declaration is legal only when its complete member set is
/// explicitly grouped on the full bus. A common prefix or overlap is insufficient.
fn trunk_members(names: impl Iterator<Item = Result<bus::Declaration, String>>) -> (BusStatus, Vec<String>) {
    let Ok(declarations) = names.collect::<Result<Vec<_>, _>>() else {
        return (BusStatus::LabelConflict, Vec::new());
    };
    // Preserve the first full declaration's written order for inspection.
    let Some(primary) = declarations.iter().rev().max_by_key(|d| d.members.len()) else {
        return (BusStatus::Unnamed, Vec::new());
    };
    if declarations.len() > 1 {
        let mut allowed = BTreeSet::from([primary.members.iter().collect::<BTreeSet<_>>()]);
        for declaration in declarations.iter().filter(|d| d.members.len() == primary.members.len()) {
            for group in declaration.subgroups.iter().filter(|g| g.range.len() < primary.members.len()) {
                allowed.insert(declaration.members[group.range.clone()].iter().collect());
            }
        }
        if declarations.iter().any(|d| !allowed.contains(&d.members.iter().collect::<BTreeSet<_>>())) {
            return (BusStatus::LabelConflict, Vec::new());
        }
    }
    (BusStatus::Named, primary.members.clone())
}

impl Project {
    /// Bus ports are available to the bus tool, never to the scalar wire tool.
    pub fn is_bus_port(&self, at: Point) -> bool {
        self.bus_ports().any(|(_, p)| p == at)
    }

    /// Child labels and projected parent pins on this sheet.
    pub(crate) fn bus_ports(&self) -> impl Iterator<Item = (&hierarchy::Label, Point)> {
        self.hierarchical_labels()
            .iter()
            .filter(|label| label.bus)
            .map(|label| (label, label.at))
            .chain(self.sheet_symbols().iter().flat_map(|block| self.sheet_pins(block).filter(|pin| pin.label.bus).map(|pin| (pin.label, pin.at))))
    }

    /// Only a trunk end attaches to a bus pin. A passing line does not join it.
    fn attached_ports<'a>(&'a self, group: &'a [usize]) -> impl Iterator<Item = &'a hierarchy::Label> {
        self.bus_ports().filter(move |(_, p)| group.iter().any(|&i| self.buses[i].ends().any(|end| end == *p))).map(|(label, _)| label)
    }

    /// Evaluate group membership without consulting the electrical graph.
    /// ERC and connectivity must use the same conflict decision.
    pub(super) fn bus_declarations(&self, indices: &[Vec<usize>]) -> Vec<BusGroup> {
        indices
            .iter()
            .map(|group| {
                let labels: Vec<_> = self
                    .net_labels()
                    .iter()
                    .filter(|label| label.style == Style::Bus && group.iter().any(|&i| self.buses[i].contains(label.at)))
                    .collect();
                let ports: Vec<_> = self.attached_ports(group).collect();
                let names = labels.iter().map(|l| self.bus_declaration(&l.name)).chain(ports.iter().map(|l| self.port_declaration(l)));
                let (status, members) = trunk_members(names);
                BusGroup {
                    buses: group.iter().map(|&i| self.buses[i].object_id()).collect(),
                    labels: labels.iter().map(|l| l.object_id()).collect(),
                    ports: ports.iter().map(|l| format!("label-{}", l.id)).collect(),
                    members,
                    status,
                }
            })
            .collect()
    }

    /// Port labels expose local contacts. A connected trunk can cross another
    /// sheet with no local breakout, or expose its members to local labels there.
    /// During a block trial, skip the original sheets so only the appended
    /// subtrees supply copied paths. In normal use all sheets participate.
    fn bus_paths(&self, first_sheet: usize) -> Paths {
        let mut paths = Paths::default();
        if !self.sheets.iter().any(|s| s.labels.iter().any(|l| l.bus)) {
            return paths;
        }
        for sheet in self.sheets().skip(first_sheet) {
            let Some(view) = self.for_sheet(sheet.target) else { continue };
            if view.bus_ports().next().is_none() {
                continue;
            }
            let mut local = BTreeMap::new();
            for (name, end) in view.member_contacts() {
                local.entry(name.into_owned()).or_insert(end);
            }
            for port in view.hierarchical_labels().iter().filter(|p| p.bus) {
                paths.attach(&view, port, &local, &mut BTreeMap::new());
            }
            let groups = view.bus_groups();
            for (group, spec) in groups.iter().zip(view.bus_declarations(&groups)) {
                if spec.status != BusStatus::Named || spec.ports.is_empty() {
                    continue;
                }
                let mut trunk = BTreeMap::new();
                for port in view.attached_ports(group) {
                    paths.attach(&view, port, &local, &mut trunk);
                }
            }
        }
        paths
    }

    /// Feed member edges into the ordinary project graph. No bus net is created.
    /// A block's flat root cannot own bus drawings. Its copied trunks all live
    /// on appended sheets. Resolve these separately from the original host so a
    /// host trunk cannot bridge two copied ports in the isolated comparison.
    pub(crate) fn link_bus_ports(&self, links: &mut Vec<[WireEndpoint; 2]>, isolated_host: Option<&Project>) {
        if let Some(host) = isolated_host {
            host.bus_paths(0).resolve(|edge| links.push(edge));
        }
        let first_sheet = isolated_host.map_or(0, |host| host.sheets.len());
        self.bus_paths(first_sheet).resolve(|edge| links.push(edge));
    }

    /// Names a new scalar label here would reach through a port. A child
    /// declaration is local even without a trunk. A projected pin needs a
    /// valid attached trunk, and an empty member path never produces a warning.
    pub(crate) fn connected_bus_members(&self) -> BTreeSet<String> {
        if self.bus_ports().next().is_none() {
            return BTreeSet::new();
        }
        let mut ports: BTreeSet<_> = self.hierarchical_labels().iter().filter(|label| label.bus).map(|label| label.id).collect();
        let groups = self.bus_groups();
        for (group, spec) in groups.iter().zip(self.bus_declarations(&groups)) {
            if spec.status == BusStatus::Named {
                ports.extend(self.attached_ports(group).map(|port| port.id));
            }
        }
        let mut paths = self.bus_paths(0);
        let contacts = paths.resolve(|_| {});
        let graph = self.borrowed_electrical_connectivity();
        let mut names = BTreeSet::new();
        for port in ports {
            let Some(slots) = paths.slots.get(&port) else { continue };
            for (name, &slot) in slots {
                if contacts.get(&root(&mut paths.parent, slot)).is_some_and(|&end| graph.overview_net_index(end).is_some()) {
                    names.insert(name.clone());
                }
            }
        }
        names
    }

    /// Report actual scalar nets even on pass-through sheets with no local anchors.
    pub(super) fn inspected_bus_ports(&self) -> Vec<Value> {
        if self.bus_ports().next().is_none() {
            return Vec::new();
        }
        let mut paths = self.bus_paths(0);
        let contacts = paths.resolve(|_| {});
        let graph = self.borrowed_electrical_connectivity();
        self.bus_ports()
            .map(|(label, at)| {
                let declaration = self.port_declaration(label).unwrap_or_default();
                let members: Vec<_> = declaration
                    .members
                    .iter()
                    .map(|name| {
                        let net = paths
                            .slots
                            .get(&label.id)
                            .and_then(|m| m.get(name))
                            .and_then(|&slot| contacts.get(&root(&mut paths.parent, slot)))
                            .and_then(|&end| graph.overview_net_index(end))
                            .map(|i| graph.net_name(i));
                        json!({"name":name,"net":net})
                    })
                    .collect();
                let mut result = json!({"id":format!("label-{}",label.id),"name":label.name,"at":at,"members":members});
                if let Some(caption) = &label.bus_caption {
                    result["bus_caption"] = json!(caption);
                }
                declaration.inspect_subgroups(&mut result);
                result
            })
            .collect()
    }
}
