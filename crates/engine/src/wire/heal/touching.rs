//! Connections that the pins of a placed or moved part make where they land: which nets they would
//! join, and the links to other parts' pins.
use super::*;
use crate::schematic::{Connectivity, Terminal};
use serde_json::{Value, json};

/// What an edit does where the pins of a placed or moved part land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing {
    /// Connect a pin to another symbol's pin at exactly the same point. Wires connect either way.
    pub connect_pins: bool,
    /// Accept connections that join two established nets, instead of refusing the edit.
    pub join_nets: bool,
}

impl Default for Landing {
    fn default() -> Self {
        Self { connect_pins: true, join_nets: false }
    }
}

impl Landing {
    /// The choices in a command's `connect_pins` and `join_nets` parameters, with the defaults for
    /// those omitted.
    pub(crate) fn from_params(params: &Value) -> Self {
        let default = Self::default();
        Self {
            connect_pins: params["connect_pins"].as_bool().unwrap_or(default.connect_pins),
            join_nets: params["join_nets"].as_bool().unwrap_or(default.join_nets),
        }
    }
}

/// How an edit's contacts and routes are completed before it is published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Healing {
    /// Clean up the routes that the edit touched. Exact contacts connect either way.
    pub auto_heal: bool,
    pub landing: Landing,
}

impl Healing {
    /// The choices in a command's parameters, with the defaults for those omitted.
    pub(crate) fn from_params(params: &Value) -> Self {
        Self { auto_heal: crate::wire::auto_heal(params), landing: Landing::from_params(params) }
    }
}

impl From<bool> for Healing {
    /// Route cleanup on or off, with the defaults for landing pins.
    fn from(auto_heal: bool) -> Self {
        Self { auto_heal, landing: Landing::default() }
    }
}

/// What a landing pin can connect to: a net, or an endpoint that is in none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Net(usize),
    End(WireEndpoint),
}

/// Two established nets that a pin would join: a symbol's pin, or a sheet symbol's pin.
struct Merge {
    nets: [Option<String>; 2],
    pin: WireEndpoint,
    at: Point,
}

/// Whether a net of `project` is one that an edit should not join to another without asking: it has
/// a name or a hierarchical port, or it has a pin and besides that a wire or a pin of another
/// symbol. A loose wire without a name is free to take, and so are the pins that one symbol draws
/// on top of each other.
fn established_net(project: &Project, index: usize) -> bool {
    let graph = project.borrowed_electrical_connectivity();
    let pins = &graph.nets[index];
    // A zero-length wire only joins such stacked pins.
    let wired = || {
        graph.endpoints(index).any(|end| matches!(end, WireEndpoint::Junction(_)))
            || project.wires.iter().any(|wire| {
                let [a, b] = wire.endpoints;
                graph.net_index_for_endpoint(a) == Some(index) && project.endpoint_position(a) != project.endpoint_position(b)
            })
    };
    !graph.net_names(index).is_empty()
        || graph.endpoints(index).any(|end| !matches!(end, WireEndpoint::Terminal(_) | WireEndpoint::Junction(_)))
        || pins.windows(2).any(|pins| pins[0].symbol != pins[1].symbol)
        || (!pins.is_empty() && wired())
}

/// What a review calls a net: its name, or its first pin when it has none.
fn net_label(project: &Project, index: usize) -> Option<String> {
    let graph = project.borrowed_electrical_connectivity();
    let first = || graph.nets[index].first().map(|pin| crate::schematic::align::pin_name(project, *pin));
    graph.borrowed_net_name(index).map(str::to_owned).or_else(first)
}

/// The connections that the landing pins of one edit make, compared with the nets before them.
/// The graph is built once; connections are added on top of it, so that the edit's later pins see
/// the earlier ones.
pub(super) struct Connections {
    /// The edit before any pin connected, for its graph and references.
    project: Project,
    /// The sheet before the edit, whose nets a name can already have joined in `project`.
    before: Project,
    /// What the edit added to the sheet, on its own, so that the nets it brought along can be
    /// told from those it landed on.
    added: std::cell::OnceCell<Project>,
    parents: BTreeMap<Group, Group>,
    /// Groups that became established through a connection.
    established: BTreeSet<Group>,
    merges: Vec<Merge>,
}

impl Connections {
    /// Start from the nets of `project`, an edit of `before`.
    pub(super) fn new(project: &Project, before: &Project) -> Self {
        let mut project = project.clone();
        // Wires may have changed since the graph was last built.
        project.named_graph = Arc::default();
        Self {
            project,
            before: before.clone(),
            added: Default::default(),
            parents: BTreeMap::new(),
            established: BTreeSet::new(),
            merges: Vec::new(),
        }
    }

    fn graph(&self) -> &Connectivity {
        self.project.borrowed_electrical_connectivity()
    }

    fn root(&self, mut group: Group) -> Group {
        while let Some(&parent) = self.parents.get(&group) {
            group = parent;
        }
        group
    }

    /// The group `end` starts in: its net, or the endpoint itself when it has none. A pin that
    /// several units of one part draw is one endpoint, as the committed graph treats it, so
    /// links made from two of its appearances meet in one group.
    fn own(&self, end: WireEndpoint) -> Group {
        self.graph().net_index_for_endpoint(end).map_or_else(|| Group::End(self.logical(end)), Group::Net)
    }

    /// The first appearance, in sheet order, of the pin `end` draws when it is a symbol's pin;
    /// any other endpoint is itself.
    fn logical(&self, end: WireEndpoint) -> WireEndpoint {
        let WireEndpoint::Terminal(pin) = end else { return end };
        let Some(component) = self.project.terminal_symbol(pin).map(|symbol| symbol.component) else { return end };
        self.project
            .symbols
            .iter()
            .filter(|symbol| symbol.component == component)
            .flat_map(|symbol| symbol.terminals())
            .find(|drawn| drawn.number() == pin.number())
            .map_or(end, WireEndpoint::Terminal)
    }

    /// Whether two endpoints are connected, counting the connections added so far.
    fn joined(&self, a: WireEndpoint, b: WireEndpoint) -> bool {
        self.root(self.own(a)) == self.root(self.own(b))
    }

    /// Whether joining a group to another one merges nets, as [`established_net`] says, also
    /// through a connection added so far.
    fn is_established(&self, group: Group) -> bool {
        self.established.contains(&group) || matches!(group, Group::Net(index) if established_net(&self.project, index))
    }

    /// The symbols, wires and net labels that `before` does not have, without the rest of the sheet.
    fn added(&self) -> &Project {
        self.added.get_or_init(|| {
            let before = &self.before;
            let symbols: BTreeSet<_> = before.symbols.iter().map(|symbol| symbol.ordinal).collect();
            let wires: BTreeSet<_> = before.wires.iter().map(|wire| wire.ordinal).collect();
            let labels: BTreeSet<_> = before.net_labels().iter().map(|label| label.id).collect();
            let mut added = self.project.clone();
            let sheet = added.sheet_mut();
            Arc::make_mut(&mut sheet.symbols).retain(|symbol| !symbols.contains(&symbol.ordinal));
            Arc::make_mut(&mut sheet.wires).retain(|wire| !wires.contains(&wire.ordinal));
            Arc::make_mut(&mut sheet.net_labels).retain(|label| !labels.contains(&label.id));
            sheet.connectivity = Arc::default();
            added.named_graph = Arc::default();
            added
        })
    }

    /// The wired net that a new part's `pin` brought along when it joined net `a` of the sheet
    /// before the edit through a name, or `None` when that merges nothing: `a` is free to take,
    /// the pin has no wire of its own, or both nets already share a name.
    fn added_net(&self, a: usize, pin: Terminal) -> Option<usize> {
        let added = self.added();
        let landed = WireEndpoint::Terminal(pin);
        if !established_net(&self.before, a) || !added.wires.iter().any(|wire| wire.endpoints.contains(&landed)) {
            return None;
        }
        let (old, new) = (self.before.borrowed_electrical_connectivity(), added.borrowed_electrical_connectivity());
        let index = new.net_index_for_endpoint(landed)?;
        let shared = new.net_names(index).iter().any(|name| old.net_names(a).contains(name));
        (!shared && established_net(added, index)).then_some(index)
    }

    /// Note a merge that a name made before the pins were compared: `pin` landed on the point of a
    /// label or power pin, which joins every contact there, so both are one net in the edit although
    /// they were two before it. A pin that left its old net behind merges nothing.
    fn note_named_merge(&mut self, end: WireEndpoint, pin: Terminal, at: Point) {
        let (before, after) = (self.before.borrowed_electrical_connectivity(), self.graph());
        let landed = WireEndpoint::Terminal(pin);
        let Some(a) = before.net_index_for_endpoint(end) else { return };
        let Some(b) = before.net_index_for_endpoint(landed) else {
            if self.before.terminal_symbol(pin).is_none() {
                if let Some(b) = self.added_net(a, pin) {
                    let nets = [net_label(&self.before, a), net_label(self.added(), b)];
                    self.note(nets, WireEndpoint::Terminal(pin), at);
                } else {
                    // Pairs of established nets the pin joins: with `a` when it is one, otherwise
                    // among the nets at its other appearances, so a single one is still free.
                    let others: Vec<usize> = self.other_established_nets(a, pin, at).into_iter().collect();
                    let pairs: Vec<[usize; 2]> = if established_net(&self.before, a) {
                        others.iter().map(|&b| [a, b]).collect()
                    } else {
                        others.iter().enumerate().flat_map(|(i, &x)| others[i + 1..].iter().map(move |&y| [x, y])).collect()
                    };
                    for pair in pairs {
                        let nets = pair.map(|index| net_label(&self.before, index));
                        if !self.merges.iter().any(|merge| merge.nets == [nets[1].clone(), nets[0].clone()]) {
                            self.note(nets, WireEndpoint::Terminal(pin), at);
                        }
                    }
                }
            }
            return;
        };
        let net = after.net_index_for_endpoint(landed);
        let followed = net.is_some() && before.endpoints(b).any(|other| other != landed && after.net_index_for_endpoint(other) == net);
        if a == b || !followed || !established_net(&self.before, a) || !established_net(&self.before, b) {
            return;
        }
        let nets = [a, b].map(|index| net_label(&self.before, index));
        self.note(nets, WireEndpoint::Terminal(pin), at);
    }

    /// The established nets of `before`, other than `a`, that the new `pin` reaches at the other
    /// points where it is drawn, each once and in net order. A new part can draw one pin at several points, as the units of
    /// a multi-unit part draw a shared supply pin, so that pin can touch a name or pin of a
    /// different net at each point and join them without a wire of its own. Only pins and net
    /// labels of `before` at those other points count, so a part's own name joining a net is left
    /// alone, as for any new part.
    fn other_established_nets(&self, a: usize, pin: Terminal, at: Point) -> BTreeSet<usize> {
        let before = self.before.borrowed_electrical_connectivity();
        // The units of one part draw a shared pin as terminals of the same number.
        let Some(component) = self.project.terminal_symbol(pin).map(|symbol| symbol.component) else { return BTreeSet::new() };
        let elsewhere: BTreeSet<(i64, i64)> = self
            .project
            .symbols
            .iter()
            .filter(|symbol| symbol.component == component)
            .flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()))
            .filter(|&(drawn, point)| drawn.number() == pin.number() && point != at)
            .map(|(_, point)| (point.x_nm, point.y_nm))
            .collect();
        if elsewhere.is_empty() {
            return BTreeSet::new();
        }
        let pins = self
            .before
            .symbols
            .iter()
            .flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()))
            .map(|(old, point)| (WireEndpoint::Terminal(old), point));
        let labels = self.before.net_labels().iter().map(|label| (WireEndpoint::NetLabel(label.id), label.at));
        pins.chain(labels)
            .filter(|(_, point)| elsewhere.contains(&(point.x_nm, point.y_nm)))
            .filter_map(|(end, _)| before.net_index_for_endpoint(end))
            .filter(|&other| other != a && established_net(&self.before, other))
            .collect()
    }

    /// Add a merge to the review, once per point and pair of nets.
    fn note(&mut self, nets: [Option<String>; 2], pin: WireEndpoint, at: Point) {
        if !self.merges.iter().any(|merge| merge.at == at && merge.nets == nets) {
            self.merges.push(Merge { nets, pin, at });
        }
    }

    /// Connect `pin`, which lands at `at`, to `end`, and note it when that merges two established
    /// nets. `false` when they already were connected.
    pub(super) fn connect(&mut self, end: WireEndpoint, pin: Terminal, at: Point) -> bool {
        let own = [self.own(end), self.own(WireEndpoint::Terminal(pin))];
        let [a, b] = own.map(|group| self.root(group));
        if a == b {
            if own[0] == own[1] {
                self.note_named_merge(end, pin, at);
            }
            return false;
        }
        if self.is_established(a) && self.is_established(b) {
            // An endpoint in no net joined one through an earlier pin of the same edit. A net
            // without a name goes by its first pin.
            let name = |group| match (group, self.root(group)) {
                (Group::Net(index), _) | (_, Group::Net(index)) => net_label(&self.project, index),
                (Group::End(WireEndpoint::Terminal(pin)), _) => Some(crate::schematic::align::pin_name(&self.project, pin)),
                _ => None,
            };
            self.merges.push(Merge { nets: own.map(name), pin: WireEndpoint::Terminal(pin), at });
        }
        let established = self.is_established(a) || self.is_established(b) || matches!((a, b), (Group::End(_), Group::End(_)));
        self.parents.insert(b, a);
        // A pin on a loose wire makes the two a net of their own.
        if established || matches!(end, WireEndpoint::Junction(_)) {
            self.established.insert(a);
        }
        true
    }

    /// What a review calls the pin of a merge: `("pin", number, part reference)` for a symbol's
    /// pin, `("sheet pin", name, child sheet name)` for a sheet symbol's pin. Parts that are gone
    /// and other endpoints get empty names.
    fn pin_owner(&self, pin: WireEndpoint) -> (&'static str, String, String) {
        let project = &self.project;
        match pin {
            WireEndpoint::Terminal(pin) => {
                let part = project.terminal_symbol(pin).map_or_else(String::new, |symbol| project.reference(symbol));
                ("pin", pin.number().to_owned(), part)
            }
            WireEndpoint::SheetPin(id) => project
                .sheet_symbols()
                .iter()
                .find_map(|block| {
                    let pin = project.sheet_pins(block).find(|pin| pin.label.id == id)?;
                    Some(("sheet pin", pin.label.name.clone(), project.child_name(block).to_owned()))
                })
                .unwrap_or(("sheet pin", String::new(), String::new())),
            _ => ("pin", String::new(), String::new()),
        }
    }

    /// Note the established nets that the sheet pins of this sheet join where an edit moved them,
    /// as a moved, resized or reshaped sheet symbol does. A pin joins whatever its net holds after
    /// the edit: the named contacts at the point where it landed, and those on the wires that
    /// follow it. Each net that results is compared with the nets of `before`, and each established
    /// net ([`established_net`]) in it other than the pin's own is noted as joined to that one, at
    /// the first moved pin in it. A pin that lands on a loose wire, or on its own net, joins nothing.
    fn land_sheet_pins(&mut self) {
        let old: HashMap<WireEndpoint, Point> =
            self.before.hierarchy_endpoints().filter(|(end, _)| matches!(end, WireEndpoint::SheetPin(_))).collect();
        let moved: Vec<(WireEndpoint, Point)> = self
            .project
            .hierarchy_endpoints()
            .filter(|(end, at)| matches!(end, WireEndpoint::SheetPin(_)) && old.get(end).is_some_and(|old| old != at))
            .collect();
        let mut visited = BTreeSet::new();
        let mut found = Vec::new();
        {
            let (before, after) = (self.before.borrowed_electrical_connectivity(), self.graph());
            for (pin, at) in moved {
                let Some(net) = after.net_index_for_endpoint(pin) else { continue };
                if !visited.insert(net) {
                    continue;
                }
                let own = before.net_index_for_endpoint(pin);
                let joined: BTreeSet<usize> = after
                    .endpoints(net)
                    .filter_map(|end| before.net_index_for_endpoint(end))
                    .filter(|&index| established_net(&self.before, index))
                    .collect();
                let Some(first) = own.filter(|own| joined.contains(own)).or_else(|| joined.first().copied()) else { continue };
                found.extend(joined.into_iter().filter(|&index| index != first).map(|other| ([first, other], pin, at)));
            }
        }
        for (nets, pin, at) in found {
            let nets = nets.map(|index| net_label(&self.before, index));
            self.note(nets, pin, at);
        }
    }

    /// Refuse the edit when it merges nets and `landing` does not accept that. The error lists every
    /// merge, so that they can be reviewed together and accepted at the same revision.
    pub(super) fn review(self, landing: Landing) -> Result<(), CommandError> {
        if landing.join_nets || self.merges.is_empty() {
            return Ok(());
        }
        let pairs: Vec<_> = self
            .merges
            .iter()
            .map(|merge| {
                let [a, b] = merge.nets.each_ref().map(|net| net.as_deref().unwrap_or("an unnamed net"));
                let (kind, pin, part) = self.pin_owner(merge.pin);
                format!("{a} and {b} at {kind} {pin} of {part}")
            })
            .collect();
        let merges: Vec<_> = self
            .merges
            .iter()
            .map(|merge| {
                let (_, pin, part) = self.pin_owner(merge.pin);
                let mut entry = json!({"nets": merge.nets, "pin": merge.pin.inspect(), "part": part, "at": merge.at});
                if matches!(merge.pin, WireEndpoint::SheetPin(_)) {
                    entry["pin_name"] = json!(pin);
                }
                entry
            })
            .collect();
        Err(CommandError::JoinsNets {
            message: format!("This would join nets: {}", pairs.join("; ")),
            details: json!({"reason": "joins_nets", "merges": merges}),
        })
    }
}

impl Project {
    /// Refuse a hierarchy edit of `before` that moves sheet pins onto other established nets, as
    /// moving a sheet symbol, resizing it or moving one of its pins can, unless `landing` accepts
    /// joined nets. The refusal is the one that landing symbol pins get, with the reason
    /// `joins_nets` and a `merges` entry for each pair of nets. A pin that lands on a loose wire
    /// or on its own net is accepted.
    ///
    /// # Errors
    /// [`CommandError::JoinsNets`] when the edit joins established nets and `landing.join_nets`
    /// is false.
    pub(crate) fn review_sheet_pins(&self, before: &Project, landing: Landing) -> Result<(), CommandError> {
        if landing.join_nets {
            return Ok(());
        }
        let mut connections = Connections::new(self, before);
        connections.land_sheet_pins();
        connections.review(landing)
    }

    /// Connect the pins of the symbols that `before` does not have, as a paste adds them, to the pins of
    /// its symbols at exactly the same point. Wires are left alone.
    pub(crate) fn landed(&self, before: &Project, landing: Landing) -> Result<Project, CommandError> {
        let old: BTreeSet<u64> = before.symbols.iter().map(|symbol| symbol.ordinal).collect();
        let new: BTreeSet<u64> = self.symbols.iter().map(|symbol| symbol.ordinal).filter(|ordinal| !old.contains(ordinal)).collect();
        self.linked_where_moved(before, &new, 0, landing)
    }

    /// Connect the pins of the `moved` symbols, by ordinal, to the pins of the other symbols at
    /// exactly the same point, unless they were there in `before`. Wires are left alone. Returns the
    /// edit unchanged when nothing connects or `landing` leaves touching pins apart.
    pub(crate) fn linked_where_moved(
        &self,
        before: &Project,
        moved: &BTreeSet<u64>,
        revision: u64,
        landing: Landing,
    ) -> Result<Project, CommandError> {
        if !landing.connect_pins {
            return Ok(self.clone());
        }
        let mut edit = Edit::new(self, revision);
        let mut connections = None;
        edit.link_touching_pins(before, moved, &mut connections)?;
        if let Some(connections) = connections {
            connections.review(landing)?;
        }
        if edit.project.wires.len() == self.wires.len() {
            return Ok(self.clone());
        }
        edit.finish(false)
    }
}

impl Edit {
    /// Connect the pins of `moved` symbols to the stationary pins of other symbols at exactly the
    /// same point, with the zero-length wire that drawing a wire between them makes. Pins that were
    /// already there in `before`, and pins of symbols that moved together, keep the connections
    /// they have, so an unrelated edit does not rewire a sheet.
    ///
    /// Pins already on one net, also through a name, gain no wire. Refused where several pins at
    /// the point are not one net yet, and at a no-connect marker. `connections` collects the nets
    /// this joins, for [`Connections::review`].
    pub(super) fn link_touching_pins(
        &mut self,
        before: &Project,
        moved: &BTreeSet<u64>,
        connections: &mut Option<Connections>,
    ) -> Result<(), CommandError> {
        /// The moved pins at one point, then the stationary ones.
        type Contact = (Vec<Terminal>, Vec<Terminal>);
        let mut contacts: BTreeMap<(i64, i64), Contact> = BTreeMap::new();
        for symbol in self.project.symbols.iter().filter(|symbol| moved.contains(&symbol.ordinal)) {
            for (pin, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                if before.terminal_position(pin) != Some(at) {
                    contacts.entry((at.x_nm, at.y_nm)).or_default().0.push(pin);
                }
            }
        }
        if contacts.is_empty() {
            return Ok(());
        }
        for symbol in self.project.symbols.iter().filter(|symbol| !moved.contains(&symbol.ordinal)) {
            for (index, at) in symbol.pins().into_iter().enumerate() {
                if let Some((_, fixed)) = contacts.get_mut(&(at.x_nm, at.y_nm)) {
                    fixed.extend(symbol.terminals().get(index));
                }
            }
        }
        contacts.retain(|_, (_, fixed)| !fixed.is_empty());
        if contacts.is_empty() {
            return Ok(());
        }
        // The markers as they lie after the move.
        self.attachments = self.project.wire_attachment_policy();
        let connections = connections.get_or_insert_with(|| Connections::new(&self.project, before));
        for ((x_nm, y_nm), (landed, fixed)) in contacts {
            let at = Point { x_nm, y_nm };
            for stack in [&landed, &fixed] {
                let first = stack[0];
                if stack
                    .iter()
                    .any(|pin| pin.symbol != first.symbol && !connections.joined(WireEndpoint::Terminal(*pin), WireEndpoint::Terminal(first)))
                {
                    return Err(CommandError::InvalidParams(
                        "a pin would land on coincident pins that are not connected; join them with a wire first".into(),
                    ));
                }
            }
            // A name at the point can have joined the pins already, so no link would check this.
            self.attachments.check(at)?;
            let pairs = fixed.iter().map(|pin| (*pin, landed[0])).chain(landed[1..].iter().map(|pin| (fixed[0], *pin)));
            for (kept, landing) in pairs {
                let kept = WireEndpoint::Terminal(kept);
                if connections.connect(kept, landing, at) {
                    self.push_link(kept, WireEndpoint::Terminal(landing), at)?;
                }
            }
        }
        Ok(())
    }

    /// An endpoint of what a contact found, to look its net up before the contact changes a wire.
    pub(super) fn anchor_end(&self, anchor: Anchor) -> Option<WireEndpoint> {
        match anchor {
            Anchor::Existing(end) => Some(end),
            Anchor::Split { wire, .. } => self.project.wires.iter().find(|other| other.ordinal == wire).map(|wire| wire.endpoints[0]),
            Anchor::Free(_) => None,
        }
    }
}
