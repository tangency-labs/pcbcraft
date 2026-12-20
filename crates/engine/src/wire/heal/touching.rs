//! Joins between the pins of a placed or moved part and the stationary pins they land on.
use super::*;
use crate::schematic::{Connectivity, Terminal};
use serde_json::{Value, json};

/// What an edit does with a moved pin that lands exactly on a stationary pin of another symbol.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchingPins {
    /// Connect the two, and refuse the edit if that would join two established nets.
    #[default]
    Join,
    /// Connect the two, also when that joins two established nets.
    Merge,
    /// Leave them unconnected.
    Separate,
}

impl TouchingPins {
    /// Read the command parameter; `None` for any other value.
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "join" => Some(Self::Join),
            "merge" => Some(Self::Merge),
            "separate" => Some(Self::Separate),
            _ => None,
        }
    }

    /// The choice in a command's `touching_pins` parameter, [`Self::Join`] when it is omitted.
    pub(crate) fn from_params(params: &Value) -> Self {
        params["touching_pins"].as_str().and_then(Self::parse).unwrap_or_default()
    }
}

/// How an edit's contacts and routes are completed before it is published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Healing {
    /// Clean up the routes that the edit touched. Exact contacts connect either way.
    pub auto_heal: bool,
    pub touching_pins: TouchingPins,
}

impl Healing {
    /// The choices in a command's parameters, with the defaults for those omitted.
    pub(crate) fn from_params(params: &Value) -> Self {
        Self { auto_heal: crate::wire::auto_heal(params), touching_pins: TouchingPins::from_params(params) }
    }
}

impl From<bool> for Healing {
    /// Route cleanup on or off, with the default for touching pins.
    fn from(auto_heal: bool) -> Self {
        Self { auto_heal, touching_pins: TouchingPins::default() }
    }
}

/// One group of pins that the joins of an edit connect: a net of the graph, or a pin outside all nets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Net(usize),
    Pin(Terminal),
}

/// The groups as the planned joins connect them, without rebuilding the graph for each join.
struct Groups<'a> {
    graph: &'a Connectivity,
    parents: BTreeMap<Group, Group>,
    /// Groups that became established by a join.
    established: BTreeSet<Group>,
}

impl Groups<'_> {
    fn of(&self, pin: Terminal) -> Group {
        let mut group = self.graph.net_index_for(pin).map_or(Group::Pin(pin), Group::Net);
        while let Some(&parent) = self.parents.get(&group) {
            group = parent;
        }
        group
    }

    /// Whether a group is more than one bare pin: it has a name, a wire or pins of two symbols.
    /// The pins that one symbol draws on top of each other count as one.
    fn established(&self, group: Group) -> bool {
        self.established.contains(&group)
            || matches!(group, Group::Net(index) if !self.graph.net_names(index).is_empty()
                || self.graph.endpoints(index).any(|end| !matches!(end, WireEndpoint::Terminal(_)))
                || self.graph.nets[index].windows(2).any(|pins| pins[0].symbol != pins[1].symbol))
    }

    fn join(&mut self, a: Group, b: Group) {
        self.parents.insert(b, a);
        self.established.insert(a);
    }
}

impl Edit {
    /// Connect the pins of `moved` symbols to the stationary pins of other symbols at exactly the
    /// same point, with the zero-length wire that drawing a wire between them makes. Pins that were
    /// already there in `before`, and pins of symbols that moved together, keep the connections
    /// they have, so a reviewed sheet is not rewired by an unrelated edit.
    ///
    /// Pins already on one net, also through a name, gain no wire. Refused where several pins at
    /// the point are not one net yet, at a no-connect marker, and, for [`TouchingPins::Join`],
    /// where two established nets would become one; that error carries both nets.
    pub(super) fn link_touching_pins(&mut self, before: &Project, moved: &BTreeSet<u64>, touching: TouchingPins) -> Result<(), CommandError> {
        if touching == TouchingPins::Separate || moved.is_empty() {
            return Ok(());
        }
        /// The moved pins at one point, then the stationary ones.
        type Landing = (Vec<Terminal>, Vec<Terminal>);
        let mut landings: BTreeMap<(i64, i64), Landing> = BTreeMap::new();
        for symbol in self.project.symbols.iter().filter(|symbol| moved.contains(&symbol.ordinal)) {
            for (pin, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                if before.terminal_position(pin) != Some(at) {
                    landings.entry((at.x_nm, at.y_nm)).or_default().0.push(pin);
                }
            }
        }
        for symbol in self.project.symbols.iter().filter(|symbol| !moved.contains(&symbol.ordinal)) {
            for (index, at) in symbol.pins().into_iter().enumerate() {
                if let Some((_, fixed)) = landings.get_mut(&(at.x_nm, at.y_nm)) {
                    fixed.extend(symbol.terminals().get(index));
                }
            }
        }
        landings.retain(|_, (_, fixed)| !fixed.is_empty());
        if landings.is_empty() {
            return Ok(());
        }
        // Wire contacts of this edit have changed the graph since it was last built.
        self.project.sheet_mut().connectivity = Arc::default();
        self.project.named_graph = Arc::default();
        self.attachments = self.project.wire_attachment_policy();
        let mut links = Vec::new();
        {
            let mut groups =
                Groups { graph: self.project.borrowed_electrical_connectivity(), parents: BTreeMap::new(), established: BTreeSet::new() };
            for (&(x_nm, y_nm), (landed, fixed)) in &landings {
                let at = Point { x_nm, y_nm };
                for stack in [landed, fixed] {
                    if stack.iter().any(|pin| pin.symbol != stack[0].symbol && groups.of(*pin) != groups.of(stack[0])) {
                        return Err(CommandError::InvalidParams(
                            "a pin would land on coincident pins that are not connected; join them with a wire first".into(),
                        ));
                    }
                }
                let pairs = fixed.iter().map(|pin| (*pin, landed[0])).chain(landed[1..].iter().map(|pin| (fixed[0], *pin)));
                for (kept, landing) in pairs {
                    let (a, b) = (groups.of(kept), groups.of(landing));
                    if a == b {
                        continue;
                    }
                    if touching == TouchingPins::Join && groups.established(a) && groups.established(b) {
                        return Err(self.joins_nets([kept, landing], groups.graph, at));
                    }
                    groups.join(a, b);
                    links.push((kept, landing, at));
                }
            }
        }
        for (kept, landing, at) in links {
            self.push_link(WireEndpoint::Terminal(kept), WireEndpoint::Terminal(landing), at)?;
        }
        Ok(())
    }

    /// The refusal to join the nets of a stationary pin and the pin that lands on it.
    fn joins_nets(&self, pins: [Terminal; 2], graph: &Connectivity, at: Point) -> CommandError {
        let [kept, landing] = pins.map(|pin| {
            let part = self.project.terminal_symbol(pin).map_or_else(String::new, |symbol| self.project.reference(symbol).to_owned());
            format!("pin {} of {part}", pin.number())
        });
        // A pin without a net here joined one through an earlier pin of the same edit.
        let nets = pins.map(|pin| graph.net_index_for(pin).map(|index| graph.net_name(index)));
        let [kept_net, landing_net] = nets.each_ref().map(|net| net.as_deref().unwrap_or("its net"));
        CommandError::JoinsNets {
            message: format!("{landing} ({landing_net}) would land on {kept} ({kept_net}) and join the two nets"),
            details: json!({"reason": "touching_pins", "pins": pins.map(Terminal::inspect), "nets": nets, "at": at}),
        }
    }
}
