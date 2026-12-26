//! Bus wires and bus entries on a schematic sheet, their shared commands and their checks.
//!
//! A bus is a heavy orthogonal polyline. Buses join one another where an end of one lies on
//! another, and a bus label (see [`crate::net_labels::bus`]) whose anchor lies on a bus names
//! every bus joined to it. A bus entry is a 45° stub from a point on a bus to a wire end.
//!
//! Neither is an electrical contact. Buses and entries join no pin, wire, junction or label, so
//! a bus never merges nets: each member keeps the same-sheet net of its name, exactly as with a
//! bus label alone. What a drawn bus adds is a checked assignment. An entry reaches the member
//! whose net its wire is on, and an entry whose wire has no name, a name the bus does not carry,
//! or several members, or whose wire end touches several nets, is reported by inspection and by the electrical rules check, as are a
//! bus without a label and a bus whose labels name different members.

use crate::erc::waivers::{self, Screen};
use crate::net_labels::{Style, bus};
use crate::schematic::{GRID_NM, MirrorAxis, Point, WireEndpoint};
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Draw one bus polyline.
pub const DRAW: &str = "schematic.draw_bus";
/// Replace a bus's points, which moves or reshapes it.
pub const SET: &str = "schematic.set_bus";
/// Remove one bus polyline.
pub const DELETE: &str = "schematic.delete_bus";
/// Place one bus entry.
pub const PLACE_ENTRY: &str = "schematic.place_bus_entry";
/// Move a bus entry or change its direction.
pub const SET_ENTRY: &str = "schematic.set_bus_entry";
/// Remove one bus entry.
pub const DELETE_ENTRY: &str = "schematic.delete_bus_entry";
/// Read the sheet's buses, their names and members, and each entry's assignment.
pub const INSPECT: &str = "schematic.inspect_buses";

/// Per-sheet bus polyline limit, independent of wire and label counts.
pub const MAX_BUSES: usize = 256;
/// Per-sheet bus entry limit: room for several full-width buses.
pub const MAX_ENTRIES: usize = 512;
/// Most points in one bus polyline: two ends and the wire bend limit.
pub const MAX_POINTS: usize = wire::MAX_BENDS + 2;
/// How far an entry's wire end sits from its bus point along each axis: two grid steps.
pub const ENTRY_SIZE_NM: i64 = 2 * GRID_NM;
/// Most detailed findings in one check; totals still count every finding.
pub const MAX_FINDINGS: usize = 200;

/// Which way an entry leaves its bus, toward its wire end, on the Y-down sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    UpRight,
    DownRight,
    DownLeft,
    UpLeft,
}

impl Direction {
    /// Every direction, in the order a counterclockwise quarter turn steps through them backward.
    pub const ALL: [Self; 4] = [Self::UpRight, Self::DownRight, Self::DownLeft, Self::UpLeft];

    /// The command and stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpRight => "up_right",
            Self::DownRight => "down_right",
            Self::DownLeft => "down_left",
            Self::UpLeft => "up_left",
        }
    }

    /// The direction a command spelling names, or `None` for any other text.
    pub fn parse(spelling: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|direction| direction.as_str() == spelling)
    }

    /// Unit steps along X (right) and Y (down) from the bus point to the wire end.
    pub fn signs(self) -> (i64, i64) {
        match self {
            Self::UpRight => (1, -1),
            Self::DownRight => (1, 1),
            Self::DownLeft => (-1, 1),
            Self::UpLeft => (-1, -1),
        }
    }

    /// The direction with these unit steps; any nonnegative step counts as positive.
    fn from_signs(x: i64, y: i64) -> Self {
        match (x >= 0, y >= 0) {
            (true, false) => Self::UpRight,
            (true, true) => Self::DownRight,
            (false, true) => Self::DownLeft,
            (false, false) => Self::UpLeft,
        }
    }

    /// One counterclockwise quarter turn as seen on screen, so up-right becomes up-left.
    pub fn rotated(self) -> Self {
        let (x, y) = self.signs();
        Self::from_signs(y, -x)
    }

    /// Reflect across a screen axis: horizontal swaps left and right, vertical swaps up and down.
    pub fn mirrored(self, axis: MirrorAxis) -> Self {
        let (x, y) = self.signs();
        match axis {
            MirrorAxis::Horizontal => Self::from_signs(-x, y),
            MirrorAxis::Vertical => Self::from_signs(x, -y),
        }
    }
}

/// One drawn bus: an orthogonal polyline with at least two points.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bus {
    pub id: u64,
    pub points: Vec<Point>,
}

impl Bus {
    /// Stable command identity, `bus-N`.
    pub fn object_id(&self) -> String {
        format!("bus-{}", self.id)
    }

    /// The command format: identity and points.
    pub fn inspect(&self) -> Value {
        json!({"id": self.object_id(), "points": self.points})
    }

    /// The first and last point; buses join where one of these lies on another bus.
    pub fn ends(&self) -> impl Iterator<Item = Point> + '_ {
        self.points.first().into_iter().chain(self.points.last()).copied()
    }

    /// Whether a point lies on the drawn polyline, ends and corners included.
    pub fn contains(&self, at: Point) -> bool {
        wire::path_contains_point(&self.points, at)
    }

    /// Two to [`MAX_POINTS`] points within the schematic bounds, joined by nonzero horizontal or
    /// vertical legs.
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=MAX_POINTS).contains(&self.points.len()) {
            return Err(format!("a bus has 2 to {MAX_POINTS} points"));
        }
        if !self.points.iter().all(wire::valid_point) {
            return Err("bus points must lie within the schematic bounds".into());
        }
        if self.points.windows(2).any(|leg| leg[0] == leg[1] || (leg[0].x_nm != leg[1].x_nm && leg[0].y_nm != leg[1].y_nm)) {
            return Err("bus legs must be nonzero and horizontal or vertical".into());
        }
        Ok(())
    }
}

/// One bus entry: a 45° stub from `at` on a bus to an ordinary wire end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusEntry {
    pub id: u64,
    /// The end that sits on a bus.
    pub at: Point,
    pub direction: Direction,
}

impl BusEntry {
    /// Stable command identity, `bus-entry-N`.
    pub fn object_id(&self) -> String {
        format!("bus-entry-{}", self.id)
    }

    /// The other end, where an ordinary wire connects: [`ENTRY_SIZE_NM`] along each axis.
    pub fn wire_end(&self) -> Point {
        let (x, y) = self.direction.signs();
        Point { x_nm: self.at.x_nm + x * ENTRY_SIZE_NM, y_nm: self.at.y_nm + y * ENTRY_SIZE_NM }
    }

    /// The command format: identity, both ends and direction.
    pub fn inspect(&self) -> Value {
        json!({"id": self.object_id(), "at": self.at, "wire_end": self.wire_end(), "direction": self.direction})
    }

    /// Both ends within the schematic bounds.
    pub fn validate(&self) -> Result<(), String> {
        if wire::valid_point(&self.at) && wire::valid_point(&self.wire_end()) {
            Ok(())
        } else {
            Err("a bus entry must lie within the schematic bounds".into())
        }
    }
}

/// Whether a group of joined buses has a usable name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BusStatus {
    /// Every bus label on it names the same members.
    Named,
    /// No bus label touches it.
    Unnamed,
    /// Its bus labels name different members.
    LabelConflict,
}

/// Buses joined end to line, with the bus labels that name them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BusGroup {
    /// Bus identities in ascending order.
    pub buses: Vec<String>,
    /// Bus label identities in ascending order.
    pub labels: Vec<String>,
    /// Member names in the first label's range order; empty unless the group is named.
    pub members: Vec<String>,
    pub status: BusStatus,
}

/// What a bus entry reaches, or why it reaches no single member.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    /// Its wire is on exactly one member's net.
    Connected,
    /// Its bus end touches no bus.
    OffBus,
    /// Its bus end touches buses that are not joined to each other.
    SeveralBuses,
    /// No wire, pin or label touches its wire end.
    Unconnected,
    /// The net at its wire end has no name.
    Unlabeled,
    /// Its bus has no label, so it carries no members.
    BusUnnamed,
    /// Its bus has labels that name different members.
    BusConflict,
    /// The net at its wire end is named, but by no member of its bus.
    NotMember,
    /// The net at its wire end is the net of several members.
    Ambiguous,
    /// Its wire end touches several nets, such as two crossing wires with no junction.
    SeveralNets,
}

impl EntryStatus {
    /// The check finding for this status, if it is one. Bus-level problems are reported once
    /// for the bus, not again for each of its entries.
    pub(crate) fn finding(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Connected | Self::BusUnnamed | Self::BusConflict => None,
            Self::OffBus => Some(("bus_entry_off_bus", "error")),
            Self::SeveralBuses => Some(("bus_entry_several_buses", "error")),
            Self::Unconnected => Some(("bus_entry_unconnected", "warning")),
            Self::Unlabeled => Some(("bus_entry_unlabeled", "error")),
            Self::NotMember => Some(("bus_entry_not_member", "error")),
            Self::Ambiguous => Some(("bus_entry_ambiguous", "error")),
            Self::SeveralNets => Some(("bus_entry_several_nets", "error")),
        }
    }
}

/// One entry's assignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EntryState {
    pub id: String,
    pub at: Point,
    pub wire_end: Point,
    /// Index of its bus in [`Analysis::groups`]; absent off a bus or on several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<usize>,
    pub status: EntryStatus,
    /// The member it reaches, when connected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// The names on its wire's net when no member matches, the matching members when several
    /// do, or the names on every touched net when its wire end touches several, in ascending
    /// order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Every name on the nets its wire end touches, in ascending order, whatever its status: what
    /// a waiver of its finding depends on beside its bus. Not part of the inspected result.
    #[serde(skip)]
    pub wire_names: Vec<String>,
}

/// Every bus group and entry assignment on one sheet, worked out from one snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Analysis {
    pub groups: Vec<BusGroup>,
    pub entries: Vec<EntryState>,
}

/// One recorded bus-range member set (`[lo..=hi]`) with its authored label and width.
#[derive(Clone, Debug)]
pub(crate) struct LabelRange {
    bounds: (u32, u32),
    label: String,
    width: usize,
}

/// Tracks whether the conflicting bus labels on one bus group are exactly two member sets of
/// the same bus name with different widths, in bounded O(1) memory per group.
#[derive(Clone, Debug, Default)]
pub(crate) enum WidthConflict {
    #[default]
    Empty,
    /// Every label recorded so far shares `prefix` and `first.bounds`.
    One { prefix: String, first: LabelRange },
    /// Every label recorded so far shares `prefix` and matches either `first` or `second`, whose
    /// widths differ.
    DifferentWidths { prefix: String, first: LabelRange, second: LabelRange },
    /// Different bus names, equal-width disjoint ranges, three or more distinct ranges, or an
    /// unparseable label.
    Other,
}

impl WidthConflict {
    /// Fold one touching bus label name into the conflict state in label-ID order.
    pub(crate) fn record(&mut self, name: &str) {
        let Ok(spec) = bus::parse(name) else {
            *self = Self::Other;
            return;
        };
        let bounds = (spec.first.min(spec.last), spec.first.max(spec.last));
        match std::mem::take(self) {
            Self::Empty => {
                *self = Self::One { prefix: spec.prefix.to_owned(), first: LabelRange { bounds, label: name.to_owned(), width: spec.width } };
            }
            Self::One { prefix, first } if prefix == spec.prefix => {
                if first.bounds == bounds {
                    *self = Self::One { prefix, first };
                } else if first.width != spec.width {
                    *self = Self::DifferentWidths { prefix, first, second: LabelRange { bounds, label: name.to_owned(), width: spec.width } };
                } else {
                    *self = Self::Other;
                }
            }
            Self::DifferentWidths { prefix, first, second } if prefix == spec.prefix && (first.bounds == bounds || second.bounds == bounds) => {
                *self = Self::DifferentWidths { prefix, first, second };
            }
            _ => {
                *self = Self::Other;
            }
        }
    }

    /// Plain-language width-mismatch message, or `None` for any other conflict kind.
    pub(crate) fn into_message(self) -> Option<String> {
        match self {
            Self::DifferentWidths { first, second, .. } => Some(format!(
                "Bus labels {} ({} members) and {} ({} members) have different widths",
                first.label, first.width, second.label, second.width
            )),
            Self::Empty | Self::One { .. } | Self::Other => None,
        }
    }
}

/// One check finding, on the sheet where the bus or entry is drawn.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    /// `RULE/OBJECT`, stable for one object and rule on its sheet.
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub sheet: SheetTarget,
    /// The bus or bus entry identity.
    pub object: String,
    pub at: Point,
    /// The names involved, as in [`EntryState::names`]; bus label identities for a label
    /// conflict. Omitted when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Plain-language detail when conflicting bus labels are ranges of the same bus name with
    /// different widths. Omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The bus rule's result: every finding counted, the first [`MAX_FINDINGS`] listed.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub total_findings: usize,
    /// How many of `total_findings` are errors, counted past the detailed list. Not serialized.
    #[serde(skip)]
    pub total_errors: usize,
    pub truncated: bool,
    pub findings: Vec<Finding>,
}

/// Union-find root with path halving.
fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// What a waiver of a bus finding depends on: the finding's names, then the `carried` text such as
/// the bus members or labels. The count of names comes first, so moving a name from one list to
/// the other gives another circuit even when the joined lists are the same.
pub(crate) fn waiver_circuit(names: &[String], carried: Vec<String>) -> Vec<String> {
    waivers::counted(names, carried)
}

impl Project {
    /// Buses on the addressed sheet, in ascending identity order.
    pub fn buses(&self) -> &[Bus] {
        &self.buses
    }

    /// Bus entries on the addressed sheet, in ascending identity order.
    pub fn bus_entries(&self) -> &[BusEntry] {
        &self.bus_entries
    }

    /// Where ordinary wires meet this sheet's entries. A free wire end there is not dangling.
    pub fn bus_entry_wire_ends(&self) -> impl Iterator<Item = Point> + '_ {
        self.bus_entries.iter().map(BusEntry::wire_end)
    }

    /// Each entry's command record with its assignment `status`, and `member` when connected,
    /// in identity order; see [`Self::bus_analysis`].
    pub(crate) fn inspect_bus_entries(&self) -> Vec<Value> {
        if self.bus_entries.is_empty() {
            return Vec::new();
        }
        let analysis = self.bus_analysis();
        self.bus_entries
            .iter()
            .zip(analysis.entries)
            .map(|(entry, state)| {
                let mut value = entry.inspect();
                value["status"] = json!(state.status);
                if let Some(member) = state.member {
                    value["member"] = json!(member);
                }
                value
            })
            .collect()
    }

    /// Check every sheet's counts, identities and geometry before adoption. Codecs also check
    /// the identities against every other object type.
    pub(crate) fn validate_buses(&self) -> Result<(), String> {
        for sheet in self.sheets.iter() {
            if sheet.buses.len() > MAX_BUSES {
                return Err(format!("a sheet holds at most {MAX_BUSES} buses"));
            }
            if sheet.bus_entries.len() > MAX_ENTRIES {
                return Err(format!("a sheet holds at most {MAX_ENTRIES} bus entries"));
            }
            let mut ids = BTreeSet::new();
            for bus in sheet.buses.iter() {
                persistence::validate_id(&mut ids, bus.id)?;
                bus.validate()?;
            }
            for entry in sheet.bus_entries.iter() {
                persistence::validate_id(&mut ids, entry.id)?;
                entry.validate()?;
            }
        }
        Ok(())
    }

    /// Indices of this sheet's buses, grouped where an end of one lies on another. Groups are
    /// ordered by their lowest index, and indices ascend within a group.
    fn bus_groups(&self) -> Vec<Vec<usize>> {
        let buses = &self.buses;
        let mut parent: Vec<usize> = (0..buses.len()).collect();
        for i in 0..buses.len() {
            for j in i + 1..buses.len() {
                let (a, b) = (&buses[i], &buses[j]);
                if a.ends().any(|end| b.contains(end)) || b.ends().any(|end| a.contains(end)) {
                    let (x, y) = (root(&mut parent, i), root(&mut parent, j));
                    parent[x.max(y)] = x.min(y);
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..buses.len() {
            let r = root(&mut parent, i);
            groups.entry(r).or_default().push(i);
        }
        groups.into_values().collect()
    }

    /// Work out every bus group and entry assignment on the addressed sheet. Read-only; uses
    /// the snapshot's cached electrical graph and creates no net identities.
    pub fn bus_analysis(&self) -> Analysis {
        if self.buses.is_empty() && self.bus_entries.is_empty() {
            return Analysis::default();
        }
        let indices = self.bus_groups();
        let touching = |at: Point| -> Vec<usize> {
            indices.iter().enumerate().filter(|(_, group)| group.iter().any(|&i| self.buses[i].contains(at))).map(|(g, _)| g).collect()
        };
        let mut labels: Vec<Vec<&crate::net_labels::Label>> = vec![Vec::new(); indices.len()];
        for label in self.net_labels().iter().filter(|label| label.style == Style::Bus) {
            for group in touching(label.at) {
                labels[group].push(label);
            }
        }
        let groups: Vec<BusGroup> = indices
            .iter()
            .zip(&labels)
            .map(|(group, labels)| {
                let sets: Vec<Vec<String>> = labels.iter().filter_map(|label| bus::members(&label.name).ok()).collect();
                let distinct: BTreeSet<BTreeSet<&String>> = sets.iter().map(|members| members.iter().collect()).collect();
                let status = match distinct.len() {
                    0 => BusStatus::Unnamed,
                    1 => BusStatus::Named,
                    _ => BusStatus::LabelConflict,
                };
                BusGroup {
                    buses: group.iter().map(|&i| self.buses[i].object_id()).collect(),
                    labels: labels.iter().map(|label| label.object_id()).collect(),
                    members: if status == BusStatus::Named { sets.into_iter().next().unwrap_or_default() } else { Vec::new() },
                    status,
                }
            })
            .collect();
        if self.bus_entries.is_empty() {
            return Analysis { groups, entries: Vec::new() };
        }

        let graph = self.borrowed_electrical_connectivity();
        let net_of = |end: WireEndpoint| match end {
            WireEndpoint::Terminal(_) | WireEndpoint::Junction(_) => graph.net_index_for_endpoint(end),
            _ => graph.overview_net_index(end),
        };
        // Routes and pins once per sheet, not once per entry.
        let routes: Vec<(WireEndpoint, Vec<Point>)> = self.wires().iter().map(|wire| (wire.endpoints()[0], self.wire_path(wire))).collect();
        let contacts: Vec<(WireEndpoint, Point)> = self
            .symbols()
            .iter()
            .flat_map(|symbol| symbol.terminals().into_iter().map(WireEndpoint::Terminal).zip(symbol.pins()))
            .chain(self.hierarchy_endpoints())
            .chain(self.net_labels().iter().filter(|label| label.style.contact()).map(|label| (WireEndpoint::NetLabel(label.id), label.at)))
            .collect();
        let mut member_nets: Vec<BTreeMap<usize, Vec<String>>> = Vec::with_capacity(groups.len());
        for group in &groups {
            let mut nets: BTreeMap<usize, Vec<String>> = BTreeMap::new();
            for name in &group.members {
                if let Some(net) = self.member_contact(name).and_then(net_of) {
                    nets.entry(net).or_default().push(name.clone());
                }
            }
            member_nets.push(nets);
        }
        let entries = self
            .bus_entries
            .iter()
            .map(|entry| {
                let end = entry.wire_end();
                let mut state = EntryState {
                    id: entry.object_id(),
                    at: entry.at,
                    wire_end: end,
                    group: None,
                    status: EntryStatus::Connected,
                    member: None,
                    names: Vec::new(),
                    wire_names: Vec::new(),
                };
                // The wire side first, so that every status records the names a waiver depends on.
                let ends: Vec<WireEndpoint> = routes
                    .iter()
                    .filter(|(_, route)| wire::path_contains_point(route, end))
                    .map(|(first, _)| *first)
                    .chain(contacts.iter().filter(|(_, at)| *at == end).map(|(contact, _)| *contact))
                    .collect();
                let connected = !ends.is_empty();
                let nets: BTreeSet<usize> = ends.into_iter().filter_map(net_of).collect();
                let names: BTreeSet<String> = nets.iter().flat_map(|&net| graph.net_names(net).iter().cloned()).collect();
                state.wire_names = names.iter().cloned().collect();
                let on = touching(entry.at);
                let group = match on.as_slice() {
                    [] => {
                        state.status = EntryStatus::OffBus;
                        return state;
                    }
                    [group] => *group,
                    _ => {
                        state.status = EntryStatus::SeveralBuses;
                        return state;
                    }
                };
                state.group = Some(group);
                if !connected {
                    state.status = EntryStatus::Unconnected;
                    return state;
                }
                // Touching several nets, the entry reaches no single member, whatever they carry.
                if nets.len() > 1 {
                    state.status = EntryStatus::SeveralNets;
                    state.names = names.into_iter().collect();
                    return state;
                }
                if names.is_empty() {
                    state.status = EntryStatus::Unlabeled;
                    return state;
                }
                match groups[group].status {
                    BusStatus::Unnamed => state.status = EntryStatus::BusUnnamed,
                    BusStatus::LabelConflict => state.status = EntryStatus::BusConflict,
                    BusStatus::Named => {
                        let mut matches: Vec<String> = nets.iter().filter_map(|net| member_nets[group].get(net)).flatten().cloned().collect();
                        matches.sort();
                        matches.dedup();
                        match matches.len() {
                            0 => {
                                state.status = EntryStatus::NotMember;
                                state.names = names.into_iter().collect();
                            }
                            1 => state.member = matches.pop(),
                            _ => {
                                state.status = EntryStatus::Ambiguous;
                                state.names = matches;
                            }
                        }
                    }
                }
                state
            })
            .collect();
        Analysis { groups, entries }
    }

    /// Bus ends that touch no other bus, bus entry or bus label, entry bus ends off every bus,
    /// and entry wire ends that touch no wire, pin or single-net label. The editor marks these
    /// like dangling wire ends; they are view hints, not findings.
    pub fn bus_dangling_points(&self) -> Vec<Point> {
        if self.buses.is_empty() && self.bus_entries.is_empty() {
            return Vec::new();
        }
        let mut dangling = Vec::new();
        for (i, bus) in self.buses.iter().enumerate() {
            for end in bus.ends() {
                let joined = self.buses.iter().enumerate().any(|(j, other)| j != i && other.contains(end))
                    || self.bus_entries.iter().any(|entry| entry.at == end)
                    || self.net_labels().iter().any(|label| label.style == Style::Bus && label.at == end);
                if !joined {
                    dangling.push(end);
                }
            }
        }
        if self.bus_entries.is_empty() {
            return dangling;
        }
        let routes: Vec<Vec<Point>> = self.wires().iter().map(|wire| self.wire_path(wire)).collect();
        let contacts: BTreeSet<(i64, i64)> = self
            .symbols()
            .iter()
            .flat_map(|symbol| symbol.pins())
            .chain(self.hierarchy_endpoints().map(|(_, at)| at))
            .chain(self.net_labels().iter().filter(|label| label.style.contact()).map(|label| label.at))
            .map(|at| (at.x_nm, at.y_nm))
            .collect();
        for entry in self.bus_entries.iter() {
            if !self.buses.iter().any(|bus| bus.contains(entry.at)) {
                dangling.push(entry.at);
            }
            let end = entry.wire_end();
            if !contacts.contains(&(end.x_nm, end.y_nm)) && !routes.iter().any(|route| wire::path_contains_point(route, end)) {
                dangling.push(end);
            }
        }
        dangling
    }

    /// Evaluate the bus rule on every sheet in project order, then by bus group and entry
    /// identity, leaving out the findings `screen` covers. Read-only.
    pub(crate) fn check_buses(&self, screen: &mut Screen) -> Report {
        let mut report = Report::default();
        // `carried` is the text a waiver depends on beside the names in the finding.
        let mut add = |finding: Finding, carried: &dyn Fn() -> Vec<String>| {
            let circuit = || waiver_circuit(&finding.names, carried());
            if screen.covers(&finding.key, Some(finding.sheet.sheet), circuit, || waivers::Finding::Bus(finding.clone())) {
                return;
            }
            report.total_findings += 1;
            report.total_errors += usize::from(finding.severity == "error");
            if report.findings.len() < MAX_FINDINGS {
                report.findings.push(finding);
            } else {
                report.truncated = true;
            }
        };
        for sheet in self.sheets() {
            let Some(view) = self.for_sheet(sheet.target) else { continue };
            if view.buses.is_empty() && view.bus_entries.is_empty() {
                continue;
            }
            let analysis = view.bus_analysis();
            for (group, indices) in analysis.groups.iter().zip(view.bus_groups()) {
                let (rule, severity, names, message) = match group.status {
                    BusStatus::Named => continue,
                    BusStatus::Unnamed => ("bus_unnamed", "warning", Vec::new(), None),
                    BusStatus::LabelConflict => {
                        let mut conflict = WidthConflict::default();
                        for id in &group.labels {
                            let parsed = schematic::wiring::parse_id(id, "net-label-");
                            if let Some(label) = view.net_labels().iter().find(|label| Some(label.id) == parsed) {
                                conflict.record(&label.name);
                            } else {
                                conflict = WidthConflict::Other;
                                break;
                            }
                        }
                        ("bus_label_conflict", "error", group.labels.clone(), conflict.into_message())
                    }
                };
                let Some(&first) = indices.first() else { continue };
                let bus = &view.buses[first];
                let object = bus.object_id();
                let at = bus.points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 });
                let labels = || {
                    let labels = view.net_labels().iter().filter(|label| group.labels.contains(&label.object_id()));
                    group.buses.iter().cloned().chain(labels.map(|label| label.name.clone())).collect()
                };
                add(Finding { key: format!("{rule}/{object}"), rule, severity, sheet: sheet.target, object, at, names, message }, &labels);
            }
            for entry in analysis.entries {
                let Some((rule, severity)) = entry.status.finding() else { continue };
                let at = if matches!(entry.status, EntryStatus::OffBus | EntryStatus::SeveralBuses) { entry.at } else { entry.wire_end };
                // The wire's names and the bus members, each list counted so neither can pass for the other.
                let wire_names = entry.wire_names.clone();
                let members = || {
                    let members = entry.group.and_then(|group| analysis.groups.get(group)).map(|group| group.members.clone()).unwrap_or_default();
                    waiver_circuit(&wire_names, members)
                };
                add(
                    Finding {
                        key: format!("{rule}/{}", entry.id),
                        rule,
                        severity,
                        sheet: sheet.target,
                        object: entry.id,
                        at,
                        names: entry.names,
                        message: None,
                    },
                    &members,
                );
            }
        }
        report
    }
}

/// Parse a validated `points` parameter.
fn points(params: &Value) -> Result<Vec<Point>, CommandError> {
    serde_json::from_value(params["points"].clone()).map_err(|_| CommandError::InvalidParams("invalid bus points".into()))
}

/// Parse a `direction` parameter, keeping `current` when it is omitted.
fn direction(params: &Value, current: Option<Direction>) -> Result<Direction, CommandError> {
    match params.get("direction") {
        None => current.ok_or_else(|| CommandError::InvalidParams("a bus entry needs a direction".into())),
        Some(value) => value
            .as_str()
            .and_then(Direction::parse)
            .ok_or_else(|| CommandError::InvalidParams("direction must be up_right, down_right, down_left or up_left".into())),
    }
}

/// The index of the addressed object on this sheet, or `NotFound`.
fn find<T>(items: &[T], params: &Value, prefix: &str, id: impl Fn(&T) -> u64, what: &str) -> Result<usize, CommandError> {
    let wanted = params["id"].as_str().and_then(|value| schematic::wiring::parse_id(value, prefix));
    items.iter().position(|item| Some(id(item)) == wanted).ok_or_else(|| CommandError::NotFound(format!("unknown {what} on this sheet")))
}

impl Session {
    /// Draw, reshape or delete a bus, or place, change or delete a bus entry, as one undo step.
    /// Unknown or foreign IDs, invalid geometry, full sheets, an entry whose wire end would land
    /// on a no-connect mark, and stale revisions leave the snapshot intact; an unchanged edit
    /// records nothing. No wire, junction or net changes.
    pub(crate) fn edit_bus(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let mut project = self.open_project()?.clone();
        match command {
            DRAW => {
                if project.buses.len() >= MAX_BUSES {
                    return Err(CommandError::CapExceeded(format!("sheet already has {MAX_BUSES} buses")));
                }
                let bus = Bus { id: self.next_object_id()?, points: points(params)? };
                bus.validate().map_err(CommandError::InvalidParams)?;
                Arc::make_mut(&mut project.sheet_mut().buses).push(bus);
            }
            SET | DELETE => {
                let index = find(project.buses.as_slice(), params, "bus-", |bus| bus.id, "bus")?;
                if command == DELETE {
                    Arc::make_mut(&mut project.sheet_mut().buses).remove(index);
                } else {
                    let bus = Bus { id: project.buses[index].id, points: points(params)? };
                    bus.validate().map_err(CommandError::InvalidParams)?;
                    if project.buses[index] == bus {
                        return Ok(());
                    }
                    Arc::make_mut(&mut project.sheet_mut().buses)[index] = bus;
                }
            }
            PLACE_ENTRY => {
                if project.bus_entries.len() >= MAX_ENTRIES {
                    return Err(CommandError::CapExceeded(format!("sheet already has {MAX_ENTRIES} bus entries")));
                }
                let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
                let entry = BusEntry { id: self.next_object_id()?, at, direction: direction(params, None)? };
                entry.validate().map_err(CommandError::InvalidParams)?;
                project.wire_attachment_policy().check(entry.wire_end())?;
                Arc::make_mut(&mut project.sheet_mut().bus_entries).push(entry);
            }
            SET_ENTRY | DELETE_ENTRY => {
                let index = find(project.bus_entries.as_slice(), params, "bus-entry-", |entry| entry.id, "bus entry")?;
                if command == DELETE_ENTRY {
                    Arc::make_mut(&mut project.sheet_mut().bus_entries).remove(index);
                } else {
                    let current = &project.bus_entries[index];
                    let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
                    let entry = BusEntry { id: current.id, at, direction: direction(params, Some(current.direction))? };
                    entry.validate().map_err(CommandError::InvalidParams)?;
                    if *current == entry {
                        return Ok(());
                    }
                    if entry.wire_end() != current.wire_end() {
                        project.wire_attachment_policy().check(entry.wire_end())?;
                    }
                    Arc::make_mut(&mut project.sheet_mut().bus_entries)[index] = entry;
                }
            }
            _ => return Err(CommandError::Unknown(command.into())),
        }
        self.change(project)?;
        Ok(())
    }

    /// Read one sheet's buses, entries, bus groups and assignments without creating net
    /// identities or changing the revision.
    pub(crate) fn inspect_buses(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params["sheet"].as_str())?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
        let analysis = sheet.bus_analysis();
        Ok(json!({
            "revision": self.revision(),
            "sheet": target.id(),
            "buses": sheet.buses().iter().map(Bus::inspect).collect::<Vec<_>>(),
            "bus_entries": sheet.bus_entries().iter().map(BusEntry::inspect).collect::<Vec<_>>(),
            "groups": analysis.groups,
            "entries": analysis.entries,
        }))
    }
}

#[cfg(test)]
mod tests;
