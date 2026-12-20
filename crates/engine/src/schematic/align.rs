//! Align and distribute schematic symbols along one axis while their wiring follows.
//!
//! [`ALIGN_SYMBOLS`] lines symbol origins up on one coordinate and [`DISTRIBUTE_SYMBOLS`]
//! spaces them along it. Both plan one displacement per symbol along the chosen axis, so a
//! symbol only ever moves along that axis, and publish every move as one undo step. What is
//! attached to a moving symbol decides how its wiring follows:
//!
//! - A *tail*, a pin wire that leads only to free ends, net labels or power symbols (such as a
//!   capacitor's ground stub), moves rigidly with the symbol, together with those markers.
//! - A straight pin wire running across the axis to a junction on a run along the axis (a T on
//!   a supply rail) moves rigidly; its junction slides along the run. A tail that continues the
//!   run beyond that junction in the direction of the move, such as the rail's free end, moves
//!   with it.
//! - Any other wire keeps its far end and its bends, and its end legs stretch orthogonally as
//!   when a symbol is moved alone. A rail running pin to pin through the symbols stretches.
//!
//! A wire whose two ends move by the same displacement keeps its shape. Net labels and power
//! symbols sitting directly on a moving pin move with it unless a wire through them stays,
//! stretches or moves by another displacement.
//!
//! The plan reports the planned positions, the objects that follow, pins that would land on
//! another pin, wire or net label (at most 100 of them, with their total), and every
//! change of connectivity (nets joined, split or
//! renamed), comparing net membership before and after. A committed move that changes
//! connectivity is refused unless the caller passes `allow_connectivity_change: true`.

use crate::{
    CommandError, Project, Session,
    schematic::{GRID_NM, MAX_CENTER_NM, Point, Terminal, WireEndpoint, wiring::parse_id},
    wire::path_contains_point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Align symbol origins on one coordinate, keeping their wiring connected, in one undo step.
pub const ALIGN_SYMBOLS: &str = "schematic.align_symbols";
/// Space symbol origins along one axis, keeping their wiring connected, in one undo step.
pub const DISTRIBUTE_SYMBOLS: &str = "schematic.distribute_symbols";
/// The axes, as MCP clients name them.
pub const AXES: [&str; 2] = ["x", "y"];
/// Which coordinate [`ALIGN_SYMBOLS`] lines the symbols up on.
pub const ALIGN_ANCHORS: [&str; 5] = ["first", "last", "min", "max", "center"];
/// Which part of the row [`DISTRIBUTE_SYMBOLS`] keeps in place.
pub const DISTRIBUTE_ANCHORS: [&str; 3] = ["min", "max", "center"];
/// Most wires one tail may hold; a larger attached network is treated as fixed wiring.
const MAX_TAIL_WIRES: usize = 32;
/// Most landings a plan lists; `landings_total` still counts every one.
const MAX_LANDINGS: usize = 100;

/// The coordinate a symbol arrangement changes. Symbols move only along it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
}

impl Axis {
    /// The axis an MCP name refers to, if any.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            _ => None,
        }
    }

    /// The axis's MCP name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
        }
    }

    /// The coordinate of `point` along this axis.
    const fn of(self, point: Point) -> i64 {
        match self {
            Self::X => point.x_nm,
            Self::Y => point.y_nm,
        }
    }

    /// The coordinate of `point` across this axis.
    const fn across(self, point: Point) -> i64 {
        match self {
            Self::X => point.y_nm,
            Self::Y => point.x_nm,
        }
    }

    /// A displacement of `distance` along this axis.
    const fn along(self, distance: i64) -> Point {
        match self {
            Self::X => Point { x_nm: distance, y_nm: 0 },
            Self::Y => Point { x_nm: 0, y_nm: distance },
        }
    }
}

/// Whether `command` with `params` is a dry run of [`ALIGN_SYMBOLS`] or [`DISTRIBUTE_SYMBOLS`],
/// which answers with its plan report instead of the project inspection.
pub fn is_preview(command: &str, params: &Value) -> bool {
    matches!(command, ALIGN_SYMBOLS | DISTRIBUTE_SYMBOLS) && crate::board::transform::is_dry_run(params)
}

/// The finest arrangement grid `grid_nm` accepts: the editor's finest snap spacing.
pub const MIN_GRID_NM: i64 = 10_000;
/// The coarsest arrangement grid `grid_nm` accepts: the editor's coarsest snap spacing (1000 mil).
pub const MAX_GRID_NM: i64 = 25_400_000;

/// The arrangement grid: `grid_nm` when given (the editor passes its active schematic grid),
/// otherwise the 1.27 mm schematic grid, so headless calls without it stay deterministic.
fn grid(params: &Value) -> Result<i64, CommandError> {
    match params.get("grid_nm") {
        None => Ok(GRID_NM),
        Some(value) => value
            .as_i64()
            .filter(|grid| (MIN_GRID_NM..=MAX_GRID_NM).contains(grid))
            .ok_or_else(|| CommandError::InvalidParams(format!("grid_nm must be from {MIN_GRID_NM} to {MAX_GRID_NM} nm"))),
    }
}

/// Round to the nearest line of `grid`; a value halfway between two lines rounds up.
fn snap(value: i64, grid: i64) -> i64 {
    (value + grid / 2).div_euclid(grid) * grid
}

/// Translate with checked arithmetic and the schematic coordinate bounds.
fn shifted(point: Point, delta: Point) -> Result<Point, CommandError> {
    point
        .x_nm
        .checked_add(delta.x_nm)
        .zip(point.y_nm.checked_add(delta.y_nm))
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm })
        .filter(crate::wire::valid_point)
        .ok_or_else(|| CommandError::InvalidParams("the arrangement would move a symbol outside the schematic bounds".into()))
}

/// Read `symbols` in request order with each origin's coordinate on `axis`. Refuse malformed
/// or repeated IDs, fewer than `minimum` symbols, and a symbol that is not on the addressed
/// sheet, naming the case where it lies on another sheet of the project.
fn requested(project: &Project, params: &Value, axis: Axis, minimum: usize) -> Result<Vec<(u64, i64)>, CommandError> {
    let ids: Vec<u64> = params["symbols"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|id| id.as_str().and_then(|id| parse_id(id, "symbol-")))
        .collect::<Option<_>>()
        .ok_or_else(|| CommandError::InvalidParams("symbols must be symbol IDs".into()))?;
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(CommandError::InvalidParams("list each symbol once".into()));
    }
    if ids.len() < minimum {
        return Err(CommandError::InvalidParams(format!("select at least {minimum} symbols")));
    }
    ids.into_iter()
        .map(|id| match project.symbol_index(id) {
            Some(index) => Ok((id, axis.of(project.symbols()[index].position))),
            None if project.all_symbols().any(|symbol| symbol.ordinal == id) => {
                Err(CommandError::InvalidParams(format!("symbol-{id} is on another sheet; align or distribute the symbols of one sheet at a time")))
            }
            None => Err(CommandError::NotFound(format!("unknown symbol symbol-{id}"))),
        })
        .collect()
}

/// Plan [`ALIGN_SYMBOLS`]: the displacement of each requested symbol, in request order. The
/// target is an explicit grid coordinate `at_nm`, or an `anchor`: the first or last listed
/// symbol, the smallest or largest coordinate, or the grid line nearest the middle of them.
/// The default anchor is the first listed symbol, which then stays where it is.
fn align_deltas(project: &Project, params: &Value, axis: Axis) -> Result<Vec<(u64, i64)>, CommandError> {
    let symbols = requested(project, params, axis, 1)?;
    let grid = grid(params)?;
    let coordinates = || symbols.iter().map(|&(_, coordinate)| coordinate);
    let (min, max) = (coordinates().min().unwrap_or_default(), coordinates().max().unwrap_or_default());
    let target = match (params["anchor"].as_str(), params["at_nm"].as_i64()) {
        (Some(_), Some(_)) => return Err(CommandError::InvalidParams("give anchor or at_nm, not both".into())),
        (None, Some(at)) if at.rem_euclid(grid) != 0 => {
            return Err(CommandError::InvalidParams(format!("at_nm must lie on the {grid} nm arrangement grid")));
        }
        (None, Some(at)) => at,
        (anchor, None) => match anchor.unwrap_or("first") {
            "first" => coordinates().next().unwrap_or_default(),
            "last" => coordinates().next_back().unwrap_or_default(),
            "min" => min,
            "max" => max,
            "center" => snap((min + max).div_euclid(2), grid),
            _ => return Err(CommandError::InvalidParams("anchor must be first, last, min, max or center".into())),
        },
    };
    Ok(symbols.into_iter().map(|(id, coordinate)| (id, target - coordinate)).collect())
}

/// Plan [`DISTRIBUTE_SYMBOLS`]: the displacement of each requested symbol, in request order.
/// Symbols keep their order along the axis; ties follow request order. Offsets from the first
/// symbol are whole multiples of a grid `pitch_nm`, or spread a `span_nm` (default: the current
/// extent) as evenly as the grid allows. The `anchor` keeps the smallest coordinate (default),
/// the largest one, or the grid line nearest the middle in place. Every other symbol's target
/// is rounded to the grid, so an off-grid anchor symbol does not pull the others off the grid.
fn distribute_deltas(project: &Project, params: &Value, axis: Axis) -> Result<Vec<(u64, i64)>, CommandError> {
    let symbols = requested(project, params, axis, 2)?;
    let grid = grid(params)?;
    let (pitch, span) = (params["pitch_nm"].as_i64(), params["span_nm"].as_i64());
    if pitch.is_some() && span.is_some() {
        return Err(CommandError::InvalidParams("give pitch_nm or span_nm, not both".into()));
    }
    if pitch.is_some_and(|pitch| pitch <= 0 || pitch.rem_euclid(grid) != 0) {
        return Err(CommandError::InvalidParams(format!("pitch_nm must be a positive multiple of the {grid} nm arrangement grid")));
    }
    if span.is_some_and(|span| span < 0) {
        return Err(CommandError::InvalidParams("span_nm must not be negative".into()));
    }
    let mut order: Vec<usize> = (0..symbols.len()).collect();
    order.sort_by_key(|&index| (symbols[index].1, index));
    let (min, max) = (symbols[order[0]].1, symbols[order[order.len() - 1]].1);
    let gaps = (order.len() - 1) as i64;
    let span = span.unwrap_or(max - min);
    let offsets: Vec<i64> = (0..order.len() as i64)
        .map(|rank| match pitch {
            Some(pitch) => pitch.saturating_mul(rank),
            None => snap(span.saturating_mul(rank) / gaps, grid),
        })
        .collect();
    let last = offsets[offsets.len() - 1];
    let (base, fixed) = match params["anchor"].as_str().unwrap_or("min") {
        "min" => (min, Some(0)),
        "max" => (max.saturating_sub(last), Some(order.len() - 1)),
        "center" => (snap((min + max).div_euclid(2), grid).saturating_sub(snap(last.div_euclid(2), grid)), None),
        _ => return Err(CommandError::InvalidParams("anchor must be min, max or center".into())),
    };
    let mut targets: Vec<i64> = order
        .iter()
        .enumerate()
        .map(|(rank, &index)| if fixed == Some(rank) { symbols[index].1 } else { snap(base.saturating_add(offsets[rank]), grid) })
        .collect();
    // Rounding next to an off-grid anchor must not swap two symbols, so walking away from the
    // anchor each target is held at or past the first grid line beyond its neighbour.
    if fixed == Some(order.len() - 1) && order.len() > 1 {
        for rank in (0..order.len() - 1).rev() {
            targets[rank] = targets[rank].min(targets[rank + 1].div_euclid(grid) * grid);
        }
    } else {
        for rank in 1..order.len() {
            let ceiling = (targets[rank - 1] + grid - 1).div_euclid(grid) * grid;
            targets[rank] = targets[rank].max(ceiling);
        }
    }
    let mut deltas = vec![(0, 0); symbols.len()];
    for (rank, &index) in order.iter().enumerate() {
        let target = targets[rank];
        if !(-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&target) {
            return Err(CommandError::InvalidParams("the distribution would move a symbol outside the schematic bounds".into()));
        }
        deltas[index] = (symbols[index].0, target - symbols[index].1);
    }
    Ok(deltas)
}

/// Objects that follow one symbol together, by the same displacement.
#[derive(Default)]
struct Group {
    symbols: BTreeSet<u64>,
    junctions: BTreeSet<u64>,
    labels: BTreeSet<u64>,
    /// Wire indexes in the sheet's wire list.
    wires: BTreeSet<usize>,
}

/// The displacement of everything that moves. Objects that are absent keep their place.
#[derive(Default)]
struct Motion {
    /// Requested symbols and the power symbols that follow them, by ordinal.
    symbols: BTreeMap<u64, Point>,
    junctions: BTreeMap<u64, Point>,
    /// Net labels by ID.
    labels: BTreeMap<u64, Point>,
    /// Wires, by index, whose authored bends translate with their ends.
    wires: BTreeMap<usize, Point>,
}

/// Whether every key that `map` already holds moves by `delta`.
fn agrees<K: Ord>(map: &BTreeMap<K, Point>, keys: &BTreeSet<K>, delta: Point) -> bool {
    keys.iter().all(|key| map.get(key).is_none_or(|moved| *moved == delta))
}

impl Motion {
    /// Record `group` as moving by `delta`. A group that would give any member a second,
    /// different displacement is dropped whole, so its wiring stretches instead.
    fn claim(&mut self, group: Group, delta: Point) {
        if !(agrees(&self.symbols, &group.symbols, delta)
            && agrees(&self.junctions, &group.junctions, delta)
            && agrees(&self.labels, &group.labels, delta)
            && agrees(&self.wires, &group.wires, delta))
        {
            return;
        }
        self.symbols.extend(group.symbols.into_iter().map(|id| (id, delta)));
        self.junctions.extend(group.junctions.into_iter().map(|id| (id, delta)));
        self.labels.extend(group.labels.into_iter().map(|id| (id, delta)));
        self.wires.extend(group.wires.into_iter().map(|index| (index, delta)));
    }

    /// The planned displacement of a wire endpoint, if it moves.
    fn delta_of(&self, end: WireEndpoint) -> Option<Point> {
        match end {
            WireEndpoint::Terminal(pin) => self.symbols.get(&pin.symbol).copied(),
            WireEndpoint::Junction(id) => self.junctions.get(&id).copied(),
            WireEndpoint::NetLabel(id) => self.labels.get(&id).copied(),
            WireEndpoint::Label(_) | WireEndpoint::SheetPin(_) => None,
        }
    }

    /// Translate every planned object on a copy of `project`. Unselected wires keep their
    /// bends and follow their moved ends; healing and checks are left to the caller.
    fn apply(&self, project: &Project) -> Result<Project, CommandError> {
        let mut next = project.clone();
        let sheet = next.sheet_mut();
        for symbol in Arc::make_mut(&mut sheet.symbols) {
            if let Some(&delta) = self.symbols.get(&symbol.ordinal) {
                symbol.position = shifted(symbol.position, delta)?;
            }
        }
        for label in Arc::make_mut(&mut sheet.net_labels) {
            if let Some(&delta) = self.labels.get(&label.id) {
                label.at = shifted(label.at, delta)?;
            }
        }
        for (id, point) in Arc::make_mut(&mut sheet.junctions) {
            if let Some(&delta) = self.junctions.get(id) {
                *point = shifted(*point, delta)?;
            }
        }
        let wires = Arc::make_mut(&mut sheet.wires);
        for (&index, &delta) in &self.wires {
            if let Some(bends) = wires.get_mut(index).and_then(|wire| wire.bends.as_mut()) {
                for bend in bends {
                    *bend = shifted(*bend, delta)?;
                }
            }
        }
        sheet.connectivity = Arc::default();
        next.named_graph = Arc::default();
        Ok(next)
    }

    /// The objects that move with the requested symbols, by their inspection IDs.
    fn followers(&self, project: &Project, requested: &BTreeMap<u64, Point>) -> Value {
        json!({
            "symbols": self.symbols.keys().filter(|id| !requested.contains_key(id)).map(|&id| crate::schematic::symbol_id(id)).collect::<Vec<_>>(),
            "net_labels": self.labels.keys().map(|id| format!("net-label-{id}")).collect::<Vec<_>>(),
            "junctions": self.junctions.keys().map(|id| format!("junction-{id}")).collect::<Vec<_>>(),
            "wires": self.wires.keys().filter_map(|&index| project.wires().get(index)).map(crate::schematic::Wire::id).collect::<Vec<_>>(),
        })
    }
}

/// Wire and marker geometry of the sheet before the move, shared by every follow decision.
struct Sheet<'a> {
    project: &'a Project,
    /// Drawn route of each wire, by index.
    paths: Vec<Vec<Point>>,
    /// Wire indexes incident on each endpoint identity.
    incident: BTreeMap<WireEndpoint, Vec<usize>>,
    /// Contact-making net labels: ID and position.
    labels: Vec<(u64, Point)>,
    /// One-pin power symbols that are not selected themselves, with their pin position. A
    /// selected one keeps its planned place, even when its displacement is zero.
    power: BTreeMap<u64, Point>,
    /// Requested symbols and their displacement.
    requested: &'a BTreeMap<u64, Point>,
}

impl<'a> Sheet<'a> {
    /// Index the sheet once for planning. `requested` holds the selected symbols that move;
    /// `selected` holds every selected symbol, including those that stay put, none of which
    /// may be carried as a follower.
    fn new(project: &'a Project, requested: &'a BTreeMap<u64, Point>, selected: &BTreeSet<u64>) -> Self {
        let mut incident: BTreeMap<WireEndpoint, Vec<usize>> = BTreeMap::new();
        for (index, wire) in project.wires().iter().enumerate() {
            for end in wire.endpoints() {
                incident.entry(end).or_default().push(index);
            }
        }
        let power = project
            .power_terminals()
            .filter_map(|(end, _, at)| match end {
                WireEndpoint::Terminal(pin) => Some((pin.symbol, at)),
                _ => None,
            })
            .filter(|(symbol, _)| {
                !selected.contains(symbol) && project.symbol_index(*symbol).is_some_and(|index| project.symbols()[index].terminals().len() == 1)
            })
            .collect();
        Self {
            project,
            paths: project.wires().iter().map(|wire| project.wire_path(wire)).collect(),
            incident,
            labels: project.net_labels().iter().filter(|label| label.style.contact()).map(|label| (label.id, label.at)).collect(),
            power,
            requested,
        }
    }

    /// Decide what follows each requested symbol, in symbol ID order so the plan is
    /// deterministic: tails first, then sliding junctions. A wire whose two ends then move by
    /// the same displacement keeps its shape. Markers on the pins are decided against that
    /// settled wire motion, and the sweep and marker pass repeat until neither adds anything,
    /// so a rail that moves through a pin carries the pin's marker along.
    fn plan(&self, axis: Axis) -> Motion {
        let mut motion = Motion { symbols: self.requested.clone(), ..Motion::default() };
        for (&symbol, &delta) in self.requested {
            let Some(index) = self.project.symbol_index(symbol) else { continue };
            let placement = &self.project.symbols()[index];
            let pins = placement.pins();
            for terminal in placement.terminals() {
                let start = WireEndpoint::Terminal(terminal);
                for &wire in self.incident.get(&start).into_iter().flatten() {
                    if motion.wires.contains_key(&wire) {
                        continue;
                    }
                    if let Some(group) = self.tail(symbol, start, wire, &pins).or_else(|| self.slide(symbol, wire, axis, delta)) {
                        motion.claim(group, delta);
                    }
                }
            }
        }
        loop {
            self.carry_rigid_wires(&mut motion);
            let claimed = (motion.labels.len(), motion.symbols.len());
            for (&symbol, &delta) in self.requested {
                let Some(index) = self.project.symbol_index(symbol) else { continue };
                for pin in self.project.symbols()[index].pins() {
                    if let Some(group) = self.markers_at(pin, delta, &motion) {
                        motion.claim(group, delta);
                    }
                }
            }
            if (motion.labels.len(), motion.symbols.len()) == claimed {
                return motion;
            }
        }
    }

    /// Move every wire whose two ends both move by the same displacement by that displacement,
    /// so it keeps its shape. Wires already planned keep their displacement.
    fn carry_rigid_wires(&self, motion: &mut Motion) {
        for (index, wire) in self.project.wires().iter().enumerate() {
            if motion.wires.contains_key(&index) {
                continue;
            }
            if let [Some(a), Some(b)] = wire.endpoints().map(|end| motion.delta_of(end))
                && a == b
            {
                motion.wires.insert(index, a);
            }
        }
    }

    /// Follow `wire` away from `start`, an endpoint of the moving symbol `owner`. Return the
    /// wires, junctions, net labels and power symbols it reaches when they connect to nothing
    /// else, including markers lying on those routes away from `stops` (the points where the
    /// walk began). `None` when the walk reaches another symbol's pin, a hierarchical port, a
    /// marker also lying on another route, or more than [`MAX_TAIL_WIRES`] wires.
    fn tail(&self, owner: u64, start: WireEndpoint, wire: usize, stops: &[Point]) -> Option<Group> {
        let wires = self.project.wires();
        let mut group = Group { wires: [wire].into(), ..Group::default() };
        let mut pending: Vec<WireEndpoint> = wires.get(wire)?.endpoints().into();
        let mut seen = BTreeSet::from([start]);
        while let Some(end) = pending.pop() {
            if !seen.insert(end) {
                continue;
            }
            match end {
                WireEndpoint::Terminal(pin) if pin.symbol == owner => continue,
                WireEndpoint::Terminal(pin) if self.power.contains_key(&pin.symbol) => {
                    group.symbols.insert(pin.symbol);
                }
                WireEndpoint::Junction(id) => {
                    group.junctions.insert(id);
                }
                WireEndpoint::NetLabel(id) => {
                    group.labels.insert(id);
                }
                WireEndpoint::Terminal(_) | WireEndpoint::Label(_) | WireEndpoint::SheetPin(_) => return None,
            }
            for &next in self.incident.get(&end).into_iter().flatten() {
                if group.wires.insert(next) {
                    if group.wires.len() > MAX_TAIL_WIRES {
                        return None;
                    }
                    pending.extend(wires.get(next)?.endpoints());
                }
            }
        }
        // Labels and power pins make contact by position, so those on the tail's routes join it,
        // and one that also lies on another route ties the tail to the rest of the sheet.
        let touches = |at: Point| !stops.contains(&at) && group.wires.iter().any(|&index| path_contains_point(&self.paths[index], at));
        let labels: Vec<_> = self.labels.iter().filter(|(id, at)| group.labels.contains(id) || touches(*at)).copied().collect();
        let power: Vec<_> =
            self.power.iter().map(|(&symbol, &at)| (symbol, at)).filter(|&(symbol, at)| group.symbols.contains(&symbol) || touches(at)).collect();
        let held = |at: Point| self.paths.iter().enumerate().any(|(index, path)| !group.wires.contains(&index) && path_contains_point(path, at));
        if labels.iter().chain(&power).any(|&(_, at)| held(at)) {
            return None;
        }
        group.labels.extend(labels.into_iter().map(|(id, _)| id));
        group.symbols.extend(power.into_iter().map(|(symbol, _)| symbol));
        Some(group)
    }

    /// Slide the junction that a straight pin wire meets on a run along the move axis, when
    /// that keeps every route orthogonal: the wire runs across the axis, ends on a junction
    /// without a marker on it, and every other wire leaves the junction along the axis. A tail
    /// continuing the run beyond the junction in the direction of `delta` moves with it, so a
    /// rail's free end or end label keeps its distance from the last symbol.
    fn slide(&self, owner: u64, wire: usize, axis: Axis, delta: Point) -> Option<Group> {
        let [from, to] = self.paths.get(wire)?.as_slice() else { return None };
        if axis.of(*from) != axis.of(*to) {
            return None;
        }
        let junction = self.project.wires().get(wire)?.endpoints().into_iter().find_map(|end| match end {
            WireEndpoint::Junction(id) => Some(id),
            _ => None,
        })?;
        let at = *self.project.junctions.get(&junction)?;
        if self.labels.iter().any(|(_, point)| *point == at) || self.power.values().any(|point| *point == at) {
            return None;
        }
        let end = WireEndpoint::Junction(junction);
        let others: Vec<usize> = self.incident.get(&end)?.iter().copied().filter(|&other| other != wire).collect();
        let mut ahead = Vec::new();
        for &other in &others {
            let route = self.paths.get(other)?;
            let next = if route.first() == Some(&at) {
                route.get(1)
            } else if route.last() == Some(&at) {
                route.len().checked_sub(2).and_then(|index| route.get(index))
            } else {
                None
            };
            let next = next?;
            if *next == at || axis.across(*next) != axis.across(at) {
                return None;
            }
            if (axis.of(*next) - axis.of(at)).signum() == axis.of(delta).signum() {
                ahead.push(other);
            }
        }
        if others.is_empty() {
            return None;
        }
        let mut group = Group { junctions: [junction].into(), wires: [wire].into(), ..Group::default() };
        for other in ahead {
            if let Some(tail) = self.tail(owner, end, other, &[at]) {
                group.symbols.extend(tail.symbols);
                group.junctions.extend(tail.junctions);
                group.labels.extend(tail.labels);
                group.wires.extend(tail.wires);
            }
        }
        Some(group)
    }

    /// Net labels and power symbols directly on a pin at `at` moving by `delta`, when every wire
    /// through that point moves by `delta` too. A wire that stays behind, stretches, or moves
    /// by another displacement holds the markers in place.
    fn markers_at(&self, at: Point, delta: Point, motion: &Motion) -> Option<Group> {
        let labels: BTreeSet<u64> = self.labels.iter().filter(|(_, point)| *point == at).map(|&(id, _)| id).collect();
        let symbols: BTreeSet<u64> = self.power.iter().filter(|(_, point)| **point == at).map(|(&symbol, _)| symbol).collect();
        if labels.is_empty() && symbols.is_empty() {
            return None;
        }
        let held = self.paths.iter().enumerate().any(|(index, path)| motion.wires.get(&index) != Some(&delta) && path_contains_point(path, at));
        (!held).then_some(Group { labels, symbols, ..Group::default() })
    }
}

/// Pins of moved symbols that would come to rest on another symbol's pin, a wire or a net
/// label they did not touch before. Measured on the unhealed candidate, so healing cannot hide
/// a landing by connecting it. A pin pair where both symbols move is reported once. Returns at
/// most [`MAX_LANDINGS`] landings and the total count, so stacking many symbols on one point
/// keeps the reply bounded.
fn landings(before: &Project, after: &Project, motion: &Motion) -> (Vec<Value>, usize) {
    let pins = |project: &Project| -> BTreeMap<Terminal, Point> {
        project.symbols().iter().flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins())).collect()
    };
    let (old, new) = (pins(before), pins(after));
    let mut at_point: BTreeMap<(i64, i64), Vec<Terminal>> = BTreeMap::new();
    for (terminal, at) in &new {
        at_point.entry((at.x_nm, at.y_nm)).or_default().push(*terminal);
    }
    let old_paths: Vec<_> = before.wires().iter().map(|wire| before.wire_path(wire)).collect();
    let new_paths: Vec<_> = after.wires().iter().map(|wire| after.wire_path(wire)).collect();
    let mut found = Vec::new();
    let mut total = 0;
    for (terminal, &to) in new.iter().filter(|(terminal, _)| motion.symbols.contains_key(&terminal.symbol)) {
        let Some(&from) = old.get(terminal) else { continue };
        if from == to {
            continue;
        }
        // Rows past the cap are only counted, so their JSON is never built.
        let mut report = |on: &dyn Fn() -> Value| {
            total += 1;
            if found.len() < MAX_LANDINGS {
                found.push(json!({"pin": terminal.inspect(), "at": to, "on": on()}));
            }
        };
        for other in at_point.get(&(to.x_nm, to.y_nm)).into_iter().flatten() {
            let both_move = motion.symbols.contains_key(&other.symbol) && old.get(other) != new.get(other);
            if other.symbol != terminal.symbol && old.get(other) != Some(&from) && !(both_move && other < terminal) {
                report(&|| json!({"pin": other.inspect()}));
            }
        }
        for (index, wire) in after.wires().iter().enumerate() {
            if !wire.endpoints().contains(&WireEndpoint::Terminal(*terminal))
                && path_contains_point(&new_paths[index], to)
                && !old_paths.get(index).is_some_and(|path| path_contains_point(path, from))
            {
                report(&|| json!({"wire": wire.id()}));
            }
        }
        for label in after.net_labels().iter().filter(|label| label.style.contact() && label.at == to) {
            if !before.net_labels().iter().any(|old| old.id == label.id && old.at == from) {
                report(&|| json!({"net_label": label.object_id()}));
            }
        }
    }
    (found, total)
}

/// A readable name for one pin: its symbol's reference and pin number.
fn pin_name(project: &Project, terminal: Terminal) -> String {
    match project.terminal_symbol(terminal) {
        Some(symbol) => format!("{} pin {}", project.reference(symbol), terminal.number()),
        None => format!("{} pin {}", crate::schematic::symbol_id(terminal.symbol), terminal.number()),
    }
}

/// The group index of each member, and each group's name.
type Membership = (BTreeMap<WireEndpoint, usize>, Vec<String>);

/// The members of every named net in the project, whichever sheet they are on.
fn named_membership(project: &Project) -> Membership {
    let connectivity = project.borrowed_electrical_connectivity();
    let mut of = BTreeMap::new();
    let mut names = Vec::new();
    for index in 0..connectivity.nets.len() {
        if let Some(name) = connectivity.borrowed_net_name(index) {
            of.extend(connectivity.endpoints(index).filter(|end| !matches!(end, WireEndpoint::Junction(_))).map(|end| (end, names.len())));
            names.push(name.to_owned());
        }
    }
    (of, names)
}

/// Every pin and named anchor of the sheet with the index of its connected group, and each
/// group's name. An unconnected pin forms its own group named after its symbol and pin; an
/// unnamed group is named after its first pin. Junctions are geometry and are left out.
fn membership(project: &Project) -> Membership {
    let connectivity = project.connectivity();
    let mut of = BTreeMap::new();
    let mut names = Vec::new();
    for index in 0..connectivity.nets.len() {
        let members: Vec<_> = connectivity.endpoints(index).filter(|end| !matches!(end, WireEndpoint::Junction(_))).collect();
        if members.is_empty() {
            continue;
        }
        let name = connectivity.borrowed_net_name(index).map(str::to_owned).unwrap_or_else(|| match members.first() {
            Some(WireEndpoint::Terminal(pin)) => pin_name(project, *pin),
            _ => connectivity.net_name(index),
        });
        for member in members {
            of.insert(member, names.len());
        }
        names.push(name);
    }
    for &terminal in &connectivity.unconnected {
        of.insert(WireEndpoint::Terminal(terminal), names.len());
        names.push(pin_name(project, terminal));
    }
    (of, names)
}

/// The nets on one side of a join or split, named only as they are read, so a caller with a
/// response budget can stop early and still give the total.
pub(crate) struct NetGroup<'a> {
    groups: &'a BTreeSet<usize>,
    names: &'a [String],
}

impl<'a> NetGroup<'a> {
    /// How many nets take part, whether or not their names are read.
    pub(crate) fn len(&self) -> usize {
        self.groups.len()
    }

    /// The nets' names in group order.
    pub(crate) fn names(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        let names = self.names;
        self.groups.iter().map(move |&group| names[group].as_str())
    }
}

/// One change of electrical membership, borrowing its names from a [`ConnectivityDiff`].
pub(crate) enum ConnectivityChange<'a> {
    Joined { net: &'a str, from: NetGroup<'a> },
    Split { net: &'a str, into: NetGroup<'a> },
    Renamed { from: &'a str, to: &'a str },
}

/// How electrical membership changes from one project to another: groups of pins and named
/// anchors that were joined, split, or kept together under another name. It holds group indices
/// and one name per group; [`Self::changes`] reads the changes out of it without copying names.
pub(crate) struct ConnectivityDiff {
    old_names: Vec<String>,
    new_names: Vec<String>,
    /// The old groups that share a member with each new group.
    sources: BTreeMap<usize, BTreeSet<usize>>,
    /// The new groups that share a member with each old group.
    targets: BTreeMap<usize, BTreeSet<usize>>,
}

impl ConnectivityDiff {
    /// Compare the addressed sheets of `before` and `after` by shared pins and named anchors.
    pub(crate) fn new(before: &Project, after: &Project) -> Self {
        Self::between(membership(before), membership(after))
    }

    /// Match the groups of two memberships by the members they share.
    fn between((old_of, old_names): Membership, (new_of, new_names): Membership) -> Self {
        let mut sources: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let mut targets: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for (member, &old) in &old_of {
            if let Some(&new) = new_of.get(member) {
                sources.entry(new).or_default().insert(old);
                targets.entry(old).or_default().insert(new);
            }
        }
        Self { old_names, new_names, sources, targets }
    }

    /// Compare the named nets of two whole projects by the pins and named anchors on every
    /// sheet. Unnamed nets and lone pins are left out, as only an edit of names is compared.
    pub(crate) fn named(before: &Project, after: &Project) -> Self {
        Self::between(named_membership(before), named_membership(after))
    }

    /// Every join in new-group order, then every split and rename in old-group order.
    pub(crate) fn changes(&self) -> impl Iterator<Item = ConnectivityChange<'_>> {
        let joined = self.sources.iter().filter(|(_, olds)| olds.len() > 1).map(move |(&new, olds)| ConnectivityChange::Joined {
            net: &self.new_names[new],
            from: NetGroup { groups: olds, names: &self.old_names },
        });
        let split_or_renamed = self.targets.iter().filter_map(move |(&old, news)| {
            let net = self.old_names[old].as_str();
            if news.len() > 1 {
                return Some(ConnectivityChange::Split { net, into: NetGroup { groups: news, names: &self.new_names } });
            }
            let &new = news.first()?;
            let alone = self.sources.get(&new).is_some_and(|olds| olds.len() == 1);
            (alone && self.new_names[new] != net).then(|| ConnectivityChange::Renamed { from: net, to: &self.new_names[new] })
        });
        joined.chain(split_or_renamed)
    }
}

/// Every connectivity change from `before` to `after` (see [`ConnectivityDiff`]) with all its
/// net names, as the arrangement plan reports them.
fn connectivity_changes(before: &Project, after: &Project) -> Vec<Value> {
    ConnectivityDiff::new(before, after)
        .changes()
        .map(|change| match change {
            ConnectivityChange::Joined { net, from } => json!({"change": "joined", "net": net, "from": from.names().collect::<Vec<_>>()}),
            ConnectivityChange::Split { net, into } => json!({"change": "split", "net": net, "into": into.names().collect::<Vec<_>>()}),
            ConnectivityChange::Renamed { from, to } => json!({"change": "renamed", "from": from, "to": to}),
        })
        .collect()
}

/// One reported connectivity change in words, for a refusal message.
fn describe(change: &Value) -> String {
    let list = |value: &Value| value.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" and ");
    match change["change"].as_str() {
        Some("joined") => format!("joins {}", list(&change["from"])),
        Some("split") => format!("splits {} into {}", change["net"].as_str().unwrap_or_default(), list(&change["into"])),
        _ => format!("renames {} to {}", change["from"].as_str().unwrap_or_default(), change["to"].as_str().unwrap_or_default()),
    }
}

/// A planned symbol arrangement: the healed candidate, or why it cannot be published, and the
/// report a dry run answers with.
pub(crate) struct Arrangement {
    /// The candidate; `Ok(None)` when no symbol moves.
    pub(crate) next: Result<Option<Project>, CommandError>,
    pub(crate) report: Value,
    /// Reported connectivity changes, each worded for a refusal.
    pub(crate) changes: Vec<String>,
}

impl Project {
    /// Plan `command` ([`ALIGN_SYMBOLS`] or [`DISTRIBUTE_SYMBOLS`]) on this sheet projection
    /// at `revision`, which seeds identities allocated by healing. Invalid requests are errors.
    /// A plan that puts a moved symbol's pin outside the sheet, or that healing or the
    /// followed-wire check refuses, carries that refusal in `next` and as the report's
    /// `refusal`, so a dry run can still show its positions and landings and refuses what a
    /// commit would. With `allow_connectivity_change: true` the followed-wire check is skipped:
    /// a stretched wire running through another net's marker is then reported among the
    /// connectivity changes, which compare freshly computed nets, and accepted. With
    /// `reporting: false` (a commit) the followers and landings are not collected, so the
    /// report holds only the positions and connectivity changes.
    pub(crate) fn symbol_arrangement(&self, command: &str, params: &Value, revision: u64, reporting: bool) -> Result<Arrangement, CommandError> {
        let axis = params["axis"].as_str().and_then(Axis::parse).ok_or_else(|| CommandError::InvalidParams("axis must be x or y".into()))?;
        let deltas = if command == DISTRIBUTE_SYMBOLS { distribute_deltas(self, params, axis)? } else { align_deltas(self, params, axis)? };
        let mut positions = Vec::with_capacity(deltas.len());
        for &(id, delta) in &deltas {
            let index = self.symbol_index(id).ok_or_else(|| CommandError::NotFound(format!("unknown symbol symbol-{id}")))?;
            let symbol = &self.symbols()[index];
            let to = shifted(symbol.position, axis.along(delta))?;
            positions.push(json!({"symbol": symbol.id(), "reference": self.reference(symbol), "from": symbol.position, "to": to}));
        }
        let requested: BTreeMap<u64, Point> = deltas.iter().filter(|(_, delta)| *delta != 0).map(|&(id, delta)| (id, axis.along(delta))).collect();
        let selected: BTreeSet<u64> = deltas.iter().map(|&(id, _)| id).collect();
        let mut report = json!({
            "axis": axis.name(),
            "grid_nm": grid(params)?,
            "symbols": positions,
            "following": {"symbols": [], "net_labels": [], "junctions": [], "wires": []},
            "landings": [],
            "landings_total": 0,
            "connectivity_changes": [],
        });
        if requested.is_empty() {
            return Ok(Arrangement { next: Ok(None), report, changes: Vec::new() });
        }
        let motion = Sheet::new(self, &requested, &selected).plan(axis);
        let moved = motion.apply(self)?;
        if reporting {
            report["following"] = motion.followers(self, &requested);
            let (landed, total) = landings(self, &moved, &motion);
            report["landings"] = json!(landed);
            report["landings_total"] = json!(total);
        }
        let followed: BTreeSet<String> = motion.wires.keys().filter_map(|&index| self.wires().get(index)).map(crate::schematic::Wire::id).collect();
        let allowed = params["allow_connectivity_change"].as_bool() == Some(true);
        let touching_pins = if allowed { crate::wire::TouchingPins::Merge } else { crate::wire::TouchingPins::Join };
        let healing = crate::wire::Healing { auto_heal: crate::wire::auto_heal(params), touching_pins };
        let outside = motion
            .symbols
            .keys()
            .filter_map(|&id| moved.symbol_index(id))
            .map(|index| &moved.symbols()[index])
            .find(|symbol| !symbol.pins_fit_sheet());
        let next = match outside {
            Some(symbol) => Err(CommandError::InvalidParams(format!("{} has a pin outside the schematic bounds", moved.reference(symbol)))),
            None => moved.healed(self, revision, healing).and_then(|mut next| {
                // Healing may keep the source's connectivity cache when no wire endpoint
                // changed, but moved routes and labels can still make new contacts.
                next.sheet_mut().connectivity = Arc::default();
                next.named_graph = Arc::default();
                if !allowed {
                    next.check_followed_wires(self, &followed)?;
                }
                Ok(next)
            }),
        };
        let mut changes = Vec::new();
        match &next {
            Ok(next) => {
                let list = connectivity_changes(self, next);
                changes = list.iter().map(describe).collect();
                report["connectivity_changes"] = json!(list);
            }
            Err(error) => report["refusal"] = json!(error.to_string()),
        }
        Ok(Arrangement { next: next.map(Some), report, changes })
    }
}

impl Session {
    /// Align or distribute symbols on the addressed sheet as one undo step, as the module docs
    /// describe. `dry_run: true` validates and plans without publishing. A plan that changes
    /// connectivity is refused unless `allow_connectivity_change` is true; healing refusals are
    /// returned as they are. A plan that moves nothing leaves the revision and history alone.
    pub(crate) fn arrange_symbols(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let arrangement = self.open_project()?.symbol_arrangement(command, params, self.revision(), false)?;
        if crate::board::transform::is_dry_run(params) {
            return Ok(());
        }
        let next = arrangement.next?;
        if !arrangement.changes.is_empty() && params["allow_connectivity_change"].as_bool() != Some(true) {
            return Err(CommandError::InvalidParams(format!(
                "Moving these symbols would change connectivity: it {}. Check the plan with dry_run, or pass allow_connectivity_change: true to accept it.",
                arrangement.changes.join("; ")
            )));
        }
        if let Some(next) = next {
            self.change(next)?;
        }
        Ok(())
    }

    /// Answer a dry run of `command` with its plan, without changing the project, revision or
    /// history. The sheet is resolved as for the edit; refusals the edit would meet while
    /// healing appear in the report as `refusal`.
    pub(crate) fn preview_symbol_arrangement(&self, command: &str, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let view = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let arrangement = view.symbol_arrangement(command, params, self.revision(), true)?;
        Ok(json!({"revision": self.revision(), "dry_run": true, "arrangement": arrangement.report}))
    }
}

#[cfg(test)]
mod tests;
