//! Inspect the wire branches that meet at a junction and detach one of them.
//!
//! Detaching gives the chosen wire's end its own new free endpoint at the same point. Nothing
//! moves and nothing is deleted, so the wire keeps its far-end connection and the junction keeps
//! every other branch. The read-only inspection builds the same candidate as the edit, so its
//! preview of the resulting connections is exactly what the edit commits.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use serde_json::{Value, json};

use crate::{
    CommandError, INSPECT_JUNCTION, MAX_OBJECT_ID, Project, Session,
    schematic::{
        Point, Terminal, WireEndpoint,
        wiring::{parse_id, symbol_contact_links, terminal_alias_links},
    },
};

/// The fewest wire ends that make a junction from which a branch can be detached. With two, a
/// joint between two wires can be pulled apart; with one, the end is already free.
pub const MIN_DETACH_BRANCHES: usize = 2;

/// The direction a branch leaves its junction, read from the leg that touches the junction.
/// Schematic y grows downward, as drawn on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heading {
    Left,
    Right,
    Up,
    Down,
}

impl Heading {
    /// The direction of the first leg from `from` towards `to`, or `None` for a zero-length leg.
    fn of(from: Point, to: Point) -> Option<Self> {
        match (to.x_nm.cmp(&from.x_nm), to.y_nm.cmp(&from.y_nm)) {
            (std::cmp::Ordering::Less, _) => Some(Self::Left),
            (std::cmp::Ordering::Greater, _) => Some(Self::Right),
            (_, std::cmp::Ordering::Less) => Some(Self::Up),
            (_, std::cmp::Ordering::Greater) => Some(Self::Down),
            _ => None,
        }
    }

    /// The lowercase name used in inspection output.
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

/// One wire end at the inspected junction, with where the wire goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// The wire's stable ID, such as `wire-4`.
    pub wire: String,
    /// Which end of the wire is at the junction: 0 for `from`, 1 for `to`.
    pub end: usize,
    /// The direction the wire leaves the junction, when its route resolves.
    pub heading: Option<Heading>,
    /// The wire's other endpoint, which detaching keeps.
    pub far_end: WireEndpoint,
    /// Where the other endpoint is, when it resolves.
    pub far_at: Option<Point>,
    /// A short description of the other endpoint, such as `R1 pin 2`.
    pub far_label: String,
}

/// What one side of a detach reaches through wires on this sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Side {
    /// Wire IDs reached, in ID order.
    pub wires: Vec<String>,
    /// Part pins reached.
    pub terminals: Vec<Terminal>,
    /// Net labels, hierarchical labels and sheet pins reached; these may join further by name.
    pub interfaces: Vec<WireEndpoint>,
    /// Junction and free-end IDs reached.
    pub junctions: Vec<u64>,
    /// Short descriptions of the pins and labels reached, for display.
    pub names: Vec<String>,
}

impl Side {
    /// Publish the side in the shared inspection representation.
    fn inspect(&self) -> Value {
        json!({
            "wires": self.wires,
            "terminals": self.terminals.iter().map(|t| t.inspect()).collect::<Vec<_>>(),
            "interfaces": self.interfaces.iter().map(|e| e.inspect()).collect::<Vec<_>>(),
            "junctions": self.junctions.iter().map(|id| format!("junction-{id}")).collect::<Vec<_>>(),
            "names": self.names,
        })
    }
}

/// The connections that detaching one branch would leave, computed on the edit's own candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachPreview {
    /// The detached wire's ID.
    pub wire: String,
    /// The ID of the new free endpoint the edit gives the detached wire end.
    pub new_end: u64,
    /// What stays connected at the junction.
    pub stays: Side,
    /// What the detached branch carries away.
    pub separates: Side,
    /// Whether the detached branch still reaches the junction through another wire route.
    pub still_connected: bool,
}

/// The branches at one junction and, when a wire is chosen, the preview of detaching it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JunctionInspection {
    /// The revision the inspection describes.
    pub revision: u64,
    /// The inspected junction's ID.
    pub junction: u64,
    /// Where the junction is.
    pub at: Point,
    /// Every wire end at the junction, in wire order.
    pub branches: Vec<Branch>,
    /// The preview of detaching the chosen wire, when one was given.
    pub detach: Option<DetachPreview>,
}

impl JunctionInspection {
    /// Publish the inspection in the shared command representation.
    pub fn inspect(&self) -> Value {
        let mut out = json!({
            "revision": self.revision,
            "junction": format!("junction-{}", self.junction),
            "at": self.at,
            "branches": self.branches.iter().map(|b| json!({
                "wire": b.wire,
                "end": if b.end == 0 { "from" } else { "to" },
                "heading": b.heading.map(Heading::name),
                "far_end": b.far_end.inspect(),
                "far_at": b.far_at,
                "far_label": b.far_label,
            })).collect::<Vec<_>>(),
        });
        if let Some(preview) = &self.detach {
            out["detach_preview"] = json!({
                "wire": preview.wire,
                "new_end": format!("junction-{}", preview.new_end),
                "stays": preview.stays.inspect(),
                "separates": preview.separates.inspect(),
                "still_connected": preview.still_connected,
            });
        }
        out
    }
}

/// Read a required canonical ID parameter.
fn id_param(params: &Value, key: &str, prefix: &str) -> Result<u64, CommandError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .and_then(|text| parse_id(text, prefix))
        .ok_or_else(|| CommandError::InvalidParams(format!("invalid {key} ID")))
}

impl Project {
    /// How many wire ends meet at a junction or free endpoint on this sheet.
    pub fn junction_degree(&self, junction: u64) -> usize {
        self.wires.iter().flat_map(|wire| wire.endpoints).filter(|end| *end == WireEndpoint::Junction(junction)).count()
    }

    /// Every wire end at a junction, in wire order, with its heading and far end.
    pub fn junction_branches(&self, junction: u64) -> Vec<Branch> {
        let here = WireEndpoint::Junction(junction);
        let mut branches = Vec::new();
        for wire in self.wires.iter() {
            for (end, endpoint) in wire.endpoints.iter().enumerate() {
                if *endpoint != here {
                    continue;
                }
                let Some(&far_end) = wire.endpoints.get(1 - end) else { continue };
                let path = self.wire_path(wire);
                let heading = if end == 0 {
                    path.first().zip(path.get(1)).and_then(|(a, b)| Heading::of(*a, *b))
                } else {
                    path.len().checked_sub(2).and_then(|i| path.get(i)).zip(path.last()).and_then(|(b, a)| Heading::of(*a, *b))
                };
                branches.push(Branch {
                    wire: wire.id(),
                    end,
                    heading,
                    far_end,
                    far_at: self.endpoint_position(far_end),
                    far_label: self.endpoint_label(far_end),
                });
            }
        }
        branches
    }

    /// A short display description of an endpoint: a part pin by reference, a label by name, or
    /// a junction or free end.
    pub fn endpoint_label(&self, endpoint: WireEndpoint) -> String {
        match endpoint {
            WireEndpoint::Terminal(pin) => {
                let reference = self.symbols.iter().find(|s| s.ordinal == pin.symbol).map(|s| self.reference(s)).unwrap_or_default();
                let reference = if reference.is_empty() { format!("symbol-{}", pin.symbol) } else { reference };
                format!("{reference} pin {}", pin.number())
            }
            WireEndpoint::NetLabel(id) => {
                self.net_labels.iter().find(|l| l.id == id).map_or_else(|| format!("net-label-{id}"), |l| format!("net label {}", l.name))
            }
            WireEndpoint::Label(id) => {
                self.labels.iter().find(|l| l.id == id).map_or_else(|| format!("label-{id}"), |l| format!("hierarchical label {}", l.name))
            }
            WireEndpoint::SheetPin(id) => self
                .subsheets
                .iter()
                .flat_map(|block| self.sheet_pins(block))
                .find(|pin| pin.label.id == id)
                .map_or_else(|| format!("label-{id}"), |pin| format!("sheet pin {}", pin.label.name)),
            WireEndpoint::Junction(id) if self.junction_degree(id) > 1 => "a junction".to_owned(),
            WireEndpoint::Junction(_) => "a free end".to_owned(),
        }
    }

    /// The project after detaching `wire` from `junction`: that wire end moves to a new free
    /// endpoint `fresh` at the same point. Nothing moves and nothing is deleted. Refuses a
    /// missing junction or wire, a point where fewer than [`MIN_DETACH_BRANCHES`] wire ends
    /// meet, and a wire that does not end at the junction.
    pub fn with_detached_branch(&self, junction: u64, wire: u64, fresh: u64) -> Result<Project, CommandError> {
        let at = self.junctions.get(&junction).copied().ok_or_else(|| CommandError::NotFound("junction does not exist".to_owned()))?;
        let index = self.wires.iter().position(|w| w.ordinal == wire).ok_or_else(|| CommandError::NotFound("wire does not exist".to_owned()))?;
        if self.junction_degree(junction) < MIN_DETACH_BRANCHES {
            return Err(CommandError::InvalidParams(format!("that point is not a junction: fewer than {MIN_DETACH_BRANCHES} wire ends meet there")));
        }
        let end = self
            .wires
            .get(index)
            .and_then(|w| w.endpoints.iter().position(|e| *e == WireEndpoint::Junction(junction)))
            .ok_or_else(|| CommandError::InvalidParams("that wire does not end at the junction".to_owned()))?;
        if fresh == 0 || fresh > MAX_OBJECT_ID || self.junctions.contains_key(&fresh) {
            return Err(CommandError::CapExceeded("project has exhausted its object IDs".to_owned()));
        }
        let mut candidate = self.clone();
        Arc::make_mut(&mut candidate.sheet_mut().junctions).insert(fresh, at);
        let wires = Arc::make_mut(&mut candidate.sheet_mut().wires);
        let target =
            wires.get_mut(index).and_then(|w| w.endpoints.get_mut(end)).ok_or_else(|| CommandError::NotFound("wire does not exist".to_owned()))?;
        *target = WireEndpoint::Junction(fresh);
        candidate.sheet_mut().connectivity = Arc::default();
        candidate.named_graph = Arc::default();
        Ok(candidate)
    }

    /// Adjacency on this sheet for detach preview: wire edges plus the committed builder's
    /// authored point-contact edges (contact-style net labels and power terminals) and
    /// symbol-declared joins: shared contacts inside a unit and the aliases between repeated
    /// appearances of one terminal across the units of a part placed on this sheet. Ordinary
    /// coincident endpoints and crossings without a contact marker stay separate.
    fn sheet_adjacency(&self) -> BTreeMap<WireEndpoint, Vec<(Option<u64>, WireEndpoint)>> {
        let mut adjacent: BTreeMap<WireEndpoint, Vec<(Option<u64>, WireEndpoint)>> = BTreeMap::new();
        for wire in self.wires.iter() {
            let [a, b] = wire.endpoints;
            adjacent.entry(a).or_default().push((Some(wire.ordinal), b));
            adjacent.entry(b).or_default().push((Some(wire.ordinal), a));
        }
        for [a, b] in self.authored_contact_links().into_iter().chain(symbol_contact_links(&self.symbols)) {
            adjacent.entry(a).or_default().push((None, b));
            adjacent.entry(b).or_default().push((None, a));
        }
        // Added last, as the committed builder does, so an appearance counts as wired when any
        // edge above reaches it.
        for [a, b] in terminal_alias_links(&self.symbols, |end| adjacent.contains_key(&end)) {
            adjacent.entry(a).or_default().push((None, b));
            adjacent.entry(b).or_default().push((None, a));
        }
        adjacent
    }

    /// What `start` reaches through wires, authored point contacts and symbol-declared shared
    /// contacts on this sheet. Pins, labels and sheet pins are listed; labels may still join
    /// further by name.
    fn side_from_graph(&self, adjacent: &BTreeMap<WireEndpoint, Vec<(Option<u64>, WireEndpoint)>>, start: WireEndpoint) -> Side {
        let mut seen = BTreeSet::from([start]);
        let mut wires = BTreeSet::new();
        let mut queue = VecDeque::from([start]);
        while let Some(node) = queue.pop_front() {
            for (wire, next) in adjacent.get(&node).map(Vec::as_slice).unwrap_or_default() {
                if let Some(wire) = wire {
                    wires.insert(*wire);
                }
                if seen.insert(*next) {
                    queue.push_back(*next);
                }
            }
        }
        let mut side = Side { wires: wires.iter().map(|w| format!("wire-{w}")).collect(), ..Side::default() };
        for node in seen {
            match node {
                WireEndpoint::Terminal(pin) => side.terminals.push(pin),
                WireEndpoint::Junction(id) => side.junctions.push(id),
                other => side.interfaces.push(other),
            }
        }
        side.names = side
            .terminals
            .iter()
            .map(|t| WireEndpoint::Terminal(*t))
            .chain(side.interfaces.iter().copied())
            .map(|e| self.endpoint_label(e))
            .collect();
        side
    }

    /// What `start` reaches through wires, authored point contacts and symbol-declared shared
    /// contacts on this sheet.
    #[cfg(test)]
    fn side_from(&self, start: WireEndpoint) -> Side {
        let adjacent = self.sheet_adjacency();
        self.side_from_graph(&adjacent, start)
    }

    /// Describe a detach already applied in this candidate: what stays at `junction` and what
    /// the wire's new end `fresh` carries away.
    fn detach_preview(&self, junction: u64, wire: u64, fresh: u64) -> DetachPreview {
        let adjacent = self.sheet_adjacency();
        let stays = self.side_from_graph(&adjacent, WireEndpoint::Junction(junction));
        let separates = self.side_from_graph(&adjacent, WireEndpoint::Junction(fresh));
        let still_connected = separates.junctions.contains(&junction);
        DetachPreview { wire: format!("wire-{wire}"), new_end: fresh, stays, separates, still_connected }
    }
}

impl Session {
    /// Inspect the branches at a junction on the requested sheet and, when `wire` is given,
    /// preview detaching it. Read-only: the preview is computed on the same candidate, with the
    /// same new endpoint ID, as [`crate::DETACH_JUNCTION_BRANCH`] would commit now. A given
    /// `expected_revision` must be current.
    pub fn inspect_junction(&self, params: &Value) -> Result<JunctionInspection, CommandError> {
        self.validate_project_command(INSPECT_JUNCTION, params)?;
        if params.get("expected_revision").is_some() {
            self.check_revision(params)?;
        }
        self.sheet_transaction(INSPECT_JUNCTION, params)?.junction_inspection(params)
    }

    /// Build the inspection on this session's current sheet projection.
    pub(crate) fn junction_inspection(&self, params: &Value) -> Result<JunctionInspection, CommandError> {
        let project = self.open_project()?;
        let junction = id_param(params, "junction", "junction-")?;
        let at = project.junctions.get(&junction).copied().ok_or_else(|| CommandError::NotFound("junction does not exist".to_owned()))?;
        let detach = match params.get("wire").filter(|value| !value.is_null()) {
            Some(_) => {
                let wire = id_param(params, "wire", "wire-")?;
                let fresh = self.next_object_id()?;
                Some(project.with_detached_branch(junction, wire, fresh)?.detach_preview(junction, wire, fresh))
            }
            None => None,
        };
        Ok(JunctionInspection { revision: self.revision, junction, at, branches: project.junction_branches(junction), detach })
    }

    /// Detach one wire end from a junction as one revision and undo step. The wire keeps its far
    /// end, the junction keeps its other branches, and nothing moves.
    pub(crate) fn detach_junction_branch(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let junction = id_param(params, "junction", "junction-")?;
        let wire = id_param(params, "wire", "wire-")?;
        let fresh = self.next_object_id()?;
        let candidate = self.open_project()?.with_detached_branch(junction, wire, fresh)?;
        self.change(candidate)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
