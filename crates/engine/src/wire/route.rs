//! Route a new wire between two pins around what is already drawn on the sheet.
//!
//! [`Project::route_pins`] is a pure, bounded search over the sheet grid: it finds the cheapest
//! orthogonal route between two terminals that stays out of symbol bodies, sheet symbols and
//! label text, never passes over a pin, label anchor or bus entry it does not end on, and never
//! touches or runs along another wire. Crossing another wire at right angles is allowed but
//! costly, as in wire cleanup, and crossings stay unconnected. [`ROUTE_WIRE`] plans the route
//! with it, reports the crossings and the nets the wire joins, and adds the wire as one undo step
//! unless `dry_run` is set.

use std::{cmp::Reverse, collections::BinaryHeap, ops::Range, sync::Arc};

use serde_json::{Value, json};

use super::{
    cleanup::{BEND_COST, CROSSING_COST, Obstacle, Scene, enters, touches},
    heal, interior, path_contains_point, valid_point,
};
use crate::{
    CommandError, Project, Session,
    schematic::{
        GRID_NM, Point, Terminal, Wire, WireEndpoint,
        wiring::{Connectivity, MAX_WIRES},
    },
};

/// Route a new wire between two terminals around symbol bodies, labels and other wires.
pub const ROUTE_WIRE: &str = "schematic.route_wire";

/// Grid steps searched beyond the box around both pins. A route needing a wider detour is
/// refused instead of searched for indefinitely.
pub const SEARCH_MARGIN: i64 = 24;
/// Most grid lines per axis in one search window, including the off-grid lines of pins and
/// wires inside it. Pins farther apart are refused.
const MAX_LINES: usize = 1024;
/// Most lattice points in one search window.
const MAX_NODES: usize = 160_000;
/// Most elementary steps (lattice edges checked against an obstacle or wire, and search moves
/// examined) one route may take, so a dense sheet is refused instead of stalling the caller.
const WORK_BUDGET: usize = 16_000_000;

/// The four step directions on the lattice: +x, -x, +y, -y. Index 4 is the start, which has
/// no incoming direction.
const DIRECTIONS: usize = 4;

/// The refusal when no clear route exists inside the search window.
fn no_route() -> CommandError {
    CommandError::Unavailable(format!(
        "no route between these pins stays clear of symbol bodies, labels, other pins and wires within {SEARCH_MARGIN} grid steps; move a part or draw the wire with schematic.draw_wire bends"
    ))
}

/// The refusal when the search runs out of its work bound.
fn too_much_work() -> CommandError {
    CommandError::Unavailable("this connection needs more routing work than one command allows; draw it with schematic.draw_wire bends".into())
}

/// One wire the planned route crosses without connecting to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crossing {
    /// The crossed wire's numeric ID.
    pub wire: u64,
    /// The crossing point, inside one leg of each route.
    pub at: Point,
    /// One endpoint of the crossed wire, to name its net.
    pub end: WireEndpoint,
}

/// A checked plan for one new pin-to-pin wire, as previewed and as applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinRoute {
    /// The two terminals in request order.
    pub terminals: [Terminal; 2],
    /// The drawn route from the first terminal to the second, corners only; one point when the
    /// terminals coincide.
    pub path: Vec<Point>,
    /// Every crossing with another wire on this sheet, in route order.
    pub crossings: Vec<Crossing>,
}

impl PinRoute {
    /// Direction changes along the route.
    pub fn bends(&self) -> usize {
        self.path.len().saturating_sub(2)
    }

    /// The route length in nanometres.
    pub fn length_nm(&self) -> i64 {
        self.path.windows(2).map(|leg| (leg[0].x_nm - leg[1].x_nm).abs() + (leg[0].y_nm - leg[1].y_nm).abs()).sum()
    }

    /// The command's reply shape for this route. `graph` is the project-wide electrical
    /// connectivity before the wire is added, so names reached through other sheets count.
    /// `joins_named_nets` is true when both terminals already carry authored net names and
    /// share none: the wire would short two named nets.
    fn report(&self, graph: &Connectivity) -> Value {
        let indexes = self.terminals.map(|terminal| graph.net_index_for(terminal));
        let nets: Vec<Value> = self
            .terminals
            .iter()
            .zip(indexes)
            .map(|(terminal, index)| {
                json!({
                    "terminal": terminal.inspect(),
                    "net": index.map_or_else(|| "Unconnected".to_owned(), |index| graph.net_name(index)),
                    "names": index.map(|index| graph.net_names(index)).unwrap_or_default(),
                })
            })
            .collect();
        let already_connected = indexes[0].is_some() && indexes[0] == indexes[1];
        let joins_named_nets = match indexes {
            [Some(first), Some(second)] if first != second => {
                let (names, others) = (graph.net_names(first), graph.net_names(second));
                !names.is_empty() && !others.is_empty() && names.iter().all(|name| !others.contains(name))
            }
            _ => false,
        };
        let crossings: Vec<Value> = self
            .crossings
            .iter()
            .map(|crossing| {
                json!({
                    "wire": format!("wire-{}", crossing.wire),
                    "at": crossing.at,
                    "net": graph.net_index_for_endpoint(crossing.end).map_or_else(|| "Unconnected".to_owned(), |index| graph.net_name(index)),
                })
            })
            .collect();
        json!({
            "from": self.terminals[0].inspect(),
            "to": self.terminals[1].inspect(),
            "path": self.path,
            "bends": self.bends(),
            "length_nm": self.length_nm(),
            "crossings": crossings,
            "nets": nets,
            "already_connected": already_connected,
            "joins_named_nets": joins_named_nets,
        })
    }
}

/// The search window: sorted, distinct grid lines on each axis. Lattice node `(i, j)` is
/// `(xs[i], ys[j])` and has index `i + j * xs.len()`.
struct Lattice {
    xs: Vec<i64>,
    ys: Vec<i64>,
}

impl Lattice {
    /// Number of nodes.
    fn len(&self) -> usize {
        self.xs.len() * self.ys.len()
    }

    /// The node index of an exact point, when it lies on the lattice.
    fn node(&self, at: Point) -> Option<usize> {
        let i = self.xs.binary_search(&at.x_nm).ok()?;
        let j = self.ys.binary_search(&at.y_nm).ok()?;
        Some(i + j * self.xs.len())
    }

    /// The point of a node index.
    fn point(&self, node: usize) -> Point {
        Point { x_nm: self.xs[node % self.xs.len()], y_nm: self.ys[node / self.xs.len()] }
    }

    /// The neighbor one step in `direction` and the index of the edge between them in
    /// [`Blocks`], or `None` at the window's border. Horizontal edge `(i, j)`-`(i + 1, j)` has
    /// index `i + j * xs.len()`; vertical edge `(i, j)`-`(i, j + 1)` has the same index in the
    /// vertical table.
    fn step(&self, node: usize, direction: usize) -> Option<(usize, usize)> {
        let width = self.xs.len();
        let (i, j) = (node % width, node / width);
        match direction {
            0 if i + 1 < width => Some((node + 1, node)),
            1 if i > 0 => Some((node - 1, node - 1)),
            2 if j + 1 < self.ys.len() => Some((node + width, node)),
            3 if j > 0 => Some((node - width, node - width)),
            _ => None,
        }
    }
}

/// Indices `k` of sorted `lines` whose segment `lines[k]..lines[k + 1]` may meet the open range
/// `low..high`, widened by one line each way; callers confirm each edge with an exact check.
fn edge_span(lines: &[i64], low: i64, high: i64) -> Range<usize> {
    let first = lines.partition_point(|&line| line < low).saturating_sub(1);
    let last = lines.partition_point(|&line| line <= high).min(lines.len().saturating_sub(1));
    first..last.max(first)
}

/// Indices of sorted `lines` inside the closed range `low..=high`.
fn line_span(lines: &[i64], low: i64, high: i64) -> Range<usize> {
    lines.partition_point(|&line| line < low)..lines.partition_point(|&line| line <= high)
}

/// What the search may not do on the lattice, built once per route.
struct Blocks {
    /// Edges a step may not take: through an obstacle, or along another wire.
    horizontal: Vec<bool>,
    vertical: Vec<bool>,
    /// Nodes the route may not pass through: pins, anchors and bus entry ends it does not end
    /// on, and other wires' ends and corners.
    nodes: Vec<bool>,
    /// How many other wire legs pass straight through each node. The route may cross there
    /// at right angles but may not turn there, which would put its corner on that wire.
    on_wire: Vec<u8>,
}

impl Project {
    /// Check a request for a new wire between two terminals on this sheet and return them in
    /// request order: both must exist, neither may carry a no-connect mark, they must differ,
    /// no wire may already join them directly, and the sheet must have room for another wire.
    /// Shared by `schematic.connect_pins` and [`ROUTE_WIRE`].
    pub(crate) fn new_pin_wire(&self, params: &Value) -> Result<[Terminal; 2], CommandError> {
        let endpoint = |name: &str| {
            Terminal::parse(&params[name])
                .filter(|terminal| self.terminal_position(*terminal).is_some())
                .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must reference an existing symbol terminal")))
        };
        let terminals = [endpoint("from")?, endpoint("to")?];
        let attachments = crate::phase_timing::timed("attachment_policy", || self.wire_attachment_policy());
        for terminal in terminals {
            if let Some(at) = self.terminal_position(terminal) {
                attachments.check(at)?;
            }
        }
        if terminals[0] == terminals[1] {
            return Err(CommandError::InvalidParams("a wire needs two distinct terminals".to_owned()));
        }
        let ends = terminals.map(WireEndpoint::Terminal);
        let joined = crate::phase_timing::timed("duplicate_scan", || {
            self.wires.iter().any(|wire| wire.endpoints == ends || wire.endpoints == [ends[1], ends[0]])
        });
        if joined {
            return Err(CommandError::InvalidParams("these terminals are already joined by a wire".to_owned()));
        }
        if self.wires.len() >= MAX_WIRES {
            return Err(CommandError::CapExceeded(format!("the schematic already has {MAX_WIRES} wires")));
        }
        Ok(terminals)
    }

    /// Plan a new wire between two terminals of this sheet without editing: check the request
    /// as [`Self::new_pin_wire`] does, find the route with [`Self::route_pins`] and list where it
    /// crosses other wires.
    pub fn plan_pin_route(&self, params: &Value) -> Result<PinRoute, CommandError> {
        let terminals = self.new_pin_wire(params)?;
        let path = self.route_pins(terminals)?;
        let mut crossings = Vec::new();
        if path.len() >= 2 {
            for wire in self.wires.iter() {
                let other = self.wire_path(wire);
                let end = wire.endpoints[0];
                crossings.extend(crossing_points(&path, &other).into_iter().map(|at| Crossing { wire: wire.ordinal, at, end }));
            }
        }
        // Route order: by distance along the new route.
        let along = |at: Point| {
            let mut walked = 0;
            for leg in path.windows(2) {
                if path_contains_point(leg, at) {
                    return walked + (at.x_nm - leg[0].x_nm).abs() + (at.y_nm - leg[0].y_nm).abs();
                }
                walked += (leg[1].x_nm - leg[0].x_nm).abs() + (leg[1].y_nm - leg[0].y_nm).abs();
            }
            walked
        };
        crossings.sort_by_key(|crossing| (along(crossing.at), crossing.wire));
        Ok(PinRoute { terminals, path, crossings })
    }

    /// Find the drawn route of a new wire from the first terminal to the second, corners only.
    ///
    /// The search runs over the grid lines inside the box around both pins widened by
    /// [`SEARCH_MARGIN`] grid steps, plus the exact lines of the pins and of wires, pins and
    /// anchors inside it, so off-grid geometry is handled exactly. A step may not enter a symbol
    /// body or pin box, a sheet symbol or a label's glyph or text (as estimated for wire
    /// cleanup), or run along a drawn outline, except a box that strictly holds one of the two
    /// pins; it may not pass over a pin, hierarchy anchor, named-net anchor or bus entry end
    /// other than the two pins; and it may not touch another wire: no running along it, no
    /// corner on it and no passing over its ends or corners. It may cross another wire at right
    /// angles. It may bend only where a stored bend is valid, while its pins may lie further out.
    /// Among clear routes the lowest cost wins, counting length, each bend as
    /// [`BEND_COST`] and each crossing as [`CROSSING_COST`] grid steps; equal costs keep the
    /// first found in a fixed search order, so the result is deterministic.
    ///
    /// Coincident terminals return their one point. Refused with `unavailable` when no clear
    /// route exists inside the window or the search exceeds its work bound, and with
    /// `cap_exceeded` when the pins are too far apart for one window or the route would need
    /// more than [`super::MAX_BENDS`] bends.
    pub fn route_pins(&self, terminals: [Terminal; 2]) -> Result<Vec<Point>, CommandError> {
        let [Some(a), Some(b)] = terminals.map(|terminal| self.terminal_position(terminal)) else {
            return Err(CommandError::NotFound("terminal does not exist".into()));
        };
        if a == b {
            return Ok(vec![a]);
        }
        let mut budget = WORK_BUDGET;
        let margin = SEARCH_MARGIN * GRID_NM;
        let low = Point { x_nm: a.x_nm.min(b.x_nm).saturating_sub(margin), y_nm: a.y_nm.min(b.y_nm).saturating_sub(margin) };
        let high = Point { x_nm: a.x_nm.max(b.x_nm).saturating_add(margin), y_nm: a.y_nm.max(b.y_nm).saturating_add(margin) };
        let inside = |at: &Point| low.x_nm <= at.x_nm && at.x_nm <= high.x_nm && low.y_nm <= at.y_nm && at.y_nm <= high.y_nm;
        let scene = Scene::new(self);
        // A wire whose ends coincide draws no leg, but its ends are still contacts.
        let (routes, spots): (Vec<Vec<Point>>, Vec<Vec<Point>>) =
            self.wires.iter().map(|wire| self.wire_path(wire)).partition(|route| route.len() >= 2);
        // Contacts other than the two pins; the route may not pass over any of them.
        let points: Vec<Point> = scene
            .contacts
            .iter()
            .chain(&scene.anchors)
            .chain(&scene.tips)
            .chain(spots.iter().flatten())
            .copied()
            .filter(|at| *at != a && *at != b && inside(at))
            .collect();
        let routes: Vec<Vec<Point>> = routes
            .into_iter()
            .filter(|route| {
                super::bounds(route.iter().copied())
                    .is_some_and(|(min, max)| min.x_nm <= high.x_nm && max.x_nm >= low.x_nm && min.y_nm <= high.y_nm && max.y_nm >= low.y_nm)
            })
            .collect();
        // A box that holds a pin is exempt, as for wire cleanup: the route has to leave it.
        let obstacles: Vec<Obstacle> = scene
            .obstacles
            .iter()
            .copied()
            .filter(|obstacle| !obstacle.contains(a) && !obstacle.contains(b))
            .filter(|obstacle| {
                obstacle.low.x_nm <= high.x_nm && obstacle.high.x_nm >= low.x_nm && obstacle.low.y_nm <= high.y_nm && obstacle.high.y_nm >= low.y_nm
            })
            .collect();
        let lattice = lattice(low, high, [a, b].iter().chain(&points).copied(), &routes)?;
        let blocks = blocks(&lattice, &obstacles, &points, &routes, [a, b], &mut budget)?;
        let (Some(start), Some(target)) = (lattice.node(a), lattice.node(b)) else {
            return Err(no_route());
        };
        let nodes = search(&lattice, &blocks, start, target, &mut budget)?;
        // A route through one point twice would cross or touch itself; such a search result is
        // refused rather than stored, since a wire may pass each point only once.
        let mut visited = nodes.clone();
        visited.sort_unstable();
        visited.dedup();
        if visited.len() != nodes.len() {
            return Err(no_route());
        }
        let path = corners(nodes.into_iter().map(|node| lattice.point(node)));
        if path.len() > super::MAX_BENDS + 2 {
            return Err(CommandError::CapExceeded(format!("the clear route between these pins would need more than {} bends", super::MAX_BENDS)));
        }
        // Backstop: the route must pass the same checks wire cleanup applies to a clear route.
        let clear = !enters(&obstacles, &path)
            && !points.iter().any(|at| path_contains_point(&path, *at))
            && routes.iter().all(|other| !touches(&path, other));
        // Only the bends are stored, so only they must lie where a wire may have a bend.
        if !clear || !path[1..path.len() - 1].iter().all(valid_point) {
            return Err(no_route());
        }
        Ok(path)
    }
}

/// The lattice of the window `low..=high`: every grid line inside it, the exact lines of the
/// given points inside it, and the lines of other wires' legs that reach into it, so every such
/// leg lies on lattice lines. Refused when either axis or the node count exceeds its bound.
fn lattice(low: Point, high: Point, points: impl Iterator<Item = Point>, routes: &[Vec<Point>]) -> Result<Lattice, CommandError> {
    let grid = |low: i64, high: i64| {
        let first = low.div_euclid(GRID_NM) + i64::from(low.rem_euclid(GRID_NM) != 0);
        let last = high.div_euclid(GRID_NM);
        (first..=last).map(|line| line * GRID_NM)
    };
    let too_far = || {
        CommandError::CapExceeded(
            "these pins are too far apart to route in one search; place them closer or add bends with schematic.draw_wire".into(),
        )
    };
    let (low_x, high_x) = (low.x_nm, high.x_nm);
    let (low_y, high_y) = (low.y_nm, high.y_nm);
    if (high_x - low_x) / GRID_NM > MAX_LINES as i64 || (high_y - low_y) / GRID_NM > MAX_LINES as i64 {
        return Err(too_far());
    }
    let mut xs: Vec<i64> = grid(low_x, high_x).collect();
    let mut ys: Vec<i64> = grid(low_y, high_y).collect();
    for at in points {
        if (low_x..=high_x).contains(&at.x_nm) && (low_y..=high_y).contains(&at.y_nm) {
            xs.push(at.x_nm);
            ys.push(at.y_nm);
        }
    }
    for route in routes {
        for leg in route.windows(2) {
            let (min_x, max_x) = (leg[0].x_nm.min(leg[1].x_nm), leg[0].x_nm.max(leg[1].x_nm));
            let (min_y, max_y) = (leg[0].y_nm.min(leg[1].y_nm), leg[0].y_nm.max(leg[1].y_nm));
            if min_x > high_x || max_x < low_x || min_y > high_y || max_y < low_y {
                continue;
            }
            for x in [leg[0].x_nm, leg[1].x_nm].into_iter().filter(|x| (low_x..=high_x).contains(x)) {
                xs.push(x);
            }
            for y in [leg[0].y_nm, leg[1].y_nm].into_iter().filter(|y| (low_y..=high_y).contains(y)) {
                ys.push(y);
            }
            if xs.len() > 4 * MAX_LINES || ys.len() > 4 * MAX_LINES {
                xs.sort_unstable();
                xs.dedup();
                ys.sort_unstable();
                ys.dedup();
                if xs.len() > MAX_LINES || ys.len() > MAX_LINES {
                    return Err(too_far());
                }
            }
        }
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    if xs.len() > MAX_LINES || ys.len() > MAX_LINES || xs.len() * ys.len() > MAX_NODES {
        return Err(too_far());
    }
    Ok(Lattice { xs, ys })
}

/// Mark what the search may not do on `lattice`. Each exact edge or node check is charged to
/// `budget`; refused when it runs out.
fn blocks(
    lattice: &Lattice,
    obstacles: &[Obstacle],
    points: &[Point],
    routes: &[Vec<Point>],
    ends: [Point; 2],
    budget: &mut usize,
) -> Result<Blocks, CommandError> {
    let (xs, ys) = (&lattice.xs, &lattice.ys);
    let width = xs.len();
    let mut blocks = Blocks {
        horizontal: vec![false; lattice.len()],
        vertical: vec![false; lattice.len()],
        nodes: vec![false; lattice.len()],
        on_wire: vec![0; lattice.len()],
    };
    let mut charge = |count: usize| -> Result<(), CommandError> {
        *budget = budget.checked_sub(count.max(1)).ok_or_else(too_much_work)?;
        Ok(())
    };
    let at = |i: usize, j: usize| Point { x_nm: xs[i], y_nm: ys[j] };
    for obstacle in obstacles {
        // Rows a horizontal step could be blocked on, then the columns of edges near the box.
        for j in line_span(ys, obstacle.low.y_nm, obstacle.high.y_nm) {
            let span = edge_span(xs, obstacle.low.x_nm, obstacle.high.x_nm);
            charge(span.len())?;
            for i in span {
                if obstacle.blocks(at(i, j), at(i + 1, j)) {
                    blocks.horizontal[i + j * width] = true;
                }
            }
        }
        for i in line_span(xs, obstacle.low.x_nm, obstacle.high.x_nm) {
            let span = edge_span(ys, obstacle.low.y_nm, obstacle.high.y_nm);
            charge(span.len())?;
            for j in span {
                if obstacle.blocks(at(i, j), at(i, j + 1)) {
                    blocks.vertical[i + j * width] = true;
                }
            }
        }
    }
    for point in points {
        charge(1)?;
        if let Some(node) = lattice.node(*point) {
            blocks.nodes[node] = true;
        }
    }
    for route in routes {
        for point in route.iter().filter(|point| !ends.contains(point)) {
            charge(1)?;
            if let Some(node) = lattice.node(*point) {
                blocks.nodes[node] = true;
            }
        }
        for leg in route.windows(2) {
            let (start, end) = (leg[0], leg[1]);
            if start.y_nm == end.y_nm {
                let Ok(j) = ys.binary_search(&start.y_nm) else { continue };
                let (min, max) = (start.x_nm.min(end.x_nm), start.x_nm.max(end.x_nm));
                let span = edge_span(xs, min, max);
                charge(span.len())?;
                for i in span {
                    if heal::overlap(&[at(i, j), at(i + 1, j)], leg).is_some() {
                        blocks.horizontal[i + j * width] = true;
                    }
                }
                for i in line_span(xs, min, max).filter(|&i| min < xs[i] && xs[i] < max) {
                    let node = &mut blocks.on_wire[i + j * width];
                    *node = node.saturating_add(1);
                }
            } else if start.x_nm == end.x_nm {
                let Ok(i) = xs.binary_search(&start.x_nm) else { continue };
                let (min, max) = (start.y_nm.min(end.y_nm), start.y_nm.max(end.y_nm));
                let span = edge_span(ys, min, max);
                charge(span.len())?;
                for j in span {
                    if heal::overlap(&[at(i, j), at(i, j + 1)], leg).is_some() {
                        blocks.vertical[i + j * width] = true;
                    }
                }
                for j in line_span(ys, min, max).filter(|&j| min < ys[j] && ys[j] < max) {
                    let node = &mut blocks.on_wire[i + j * width];
                    *node = node.saturating_add(1);
                }
            }
        }
    }
    Ok(blocks)
}

/// Dijkstra over (node, incoming direction) from `start` to `target`, returning the nodes of
/// the cheapest clear route. Each move costs its length, plus [`BEND_COST`] grid steps when it
/// turns and [`CROSSING_COST`] grid steps for each wire it crosses at the node it leaves.
/// Turning back on itself, turning on another wire or outside the bounds of stored bends, and
/// entering a blocked node other than the target are not allowed. Ties go to the lower state index, so the result is deterministic.
fn search(lattice: &Lattice, blocks: &Blocks, start: usize, target: usize, budget: &mut usize) -> Result<Vec<usize>, CommandError> {
    let states = lattice.len() * (DIRECTIONS + 1);
    let mut cost = vec![i64::MAX; states];
    // State indices stay below 5 * MAX_NODES, so they fit in 32 bits.
    let mut previous = vec![u32::MAX; states];
    let mut queue = BinaryHeap::new();
    let begin = start * (DIRECTIONS + 1) + DIRECTIONS;
    cost[begin] = 0;
    queue.push(Reverse((0_i64, begin)));
    let opposite = [1, 0, 3, 2];
    let (bend, cross) = (BEND_COST * GRID_NM, CROSSING_COST * GRID_NM);
    let mut found = None;
    while let Some(Reverse((spent, state))) = queue.pop() {
        if spent > cost[state] {
            continue;
        }
        let (node, incoming) = (state / (DIRECTIONS + 1), state % (DIRECTIONS + 1));
        if node == target {
            found = Some(state);
            break;
        }
        *budget = budget.checked_sub(DIRECTIONS).ok_or_else(too_much_work)?;
        for direction in 0..DIRECTIONS {
            if incoming < DIRECTIONS && direction == opposite[incoming] {
                continue;
            }
            let turning = incoming < DIRECTIONS && direction != incoming;
            let crossed = if node == start { 0 } else { i64::from(blocks.on_wire[node]) };
            if turning && (crossed > 0 || !valid_point(&lattice.point(node))) {
                continue;
            }
            let Some((next, edge)) = lattice.step(node, direction) else { continue };
            let blocked = if direction < 2 { blocks.horizontal[edge] } else { blocks.vertical[edge] };
            if blocked || next == start || (blocks.nodes[next] && next != target) {
                continue;
            }
            let (from, to) = (lattice.point(node), lattice.point(next));
            let length = (to.x_nm - from.x_nm).abs() + (to.y_nm - from.y_nm).abs();
            let step = length.saturating_add(if turning { bend } else { 0 }).saturating_add(crossed.saturating_mul(cross));
            let total = spent.saturating_add(step);
            let into = next * (DIRECTIONS + 1) + direction;
            if total < cost[into] {
                cost[into] = total;
                previous[into] = u32::try_from(state).map_err(|_| too_much_work())?;
                queue.push(Reverse((total, into)));
            }
        }
    }
    let mut state = found.ok_or_else(no_route)?;
    let mut nodes = vec![state / (DIRECTIONS + 1)];
    while previous[state] != u32::MAX {
        state = previous[state] as usize;
        nodes.push(state / (DIRECTIONS + 1));
    }
    nodes.reverse();
    Ok(nodes)
}

/// Keep the ends and the corners of a route given point by point along orthogonal steps.
fn corners(points: impl Iterator<Item = Point>) -> Vec<Point> {
    let mut path: Vec<Point> = Vec::new();
    for point in points {
        if let [.., before, last] = path.as_slice()
            && ((before.x_nm == last.x_nm && last.x_nm == point.x_nm) || (before.y_nm == last.y_nm && last.y_nm == point.y_nm))
        {
            path.pop();
        }
        path.push(point);
    }
    path
}

/// Points where a leg of `a` crosses a leg of `b` at right angles, inside both legs. Shared
/// ends, corners on a leg and collinear overlaps are contacts, not crossings.
fn crossing_points(a: &[Point], b: &[Point]) -> Vec<Point> {
    let inside = |low: i64, at: i64, high: i64| low.min(high) < at && at < low.max(high);
    let mut found = Vec::new();
    for leg in a.windows(2) {
        for other in b.windows(2) {
            let (flat, upright) = if leg[0].y_nm == leg[1].y_nm { (leg, other) } else { (other, leg) };
            if flat[0].y_nm == flat[1].y_nm
                && upright[0].x_nm == upright[1].x_nm
                && flat[0].x_nm != flat[1].x_nm
                && upright[0].y_nm != upright[1].y_nm
                && inside(flat[0].x_nm, upright[0].x_nm, flat[1].x_nm)
                && inside(upright[0].y_nm, flat[0].y_nm, upright[1].y_nm)
            {
                found.push(Point { x_nm: upright[0].x_nm, y_nm: flat[0].y_nm });
            }
        }
    }
    found
}

impl Session {
    /// Route a new wire between two terminals as one revision-checked undo step, or preview it
    /// with `dry_run`. Without `sheet` in a multi-sheet project the sheet holding both symbols
    /// is used, as for `schematic.connect_pins`. The route is planned on that sheet first, then
    /// the edit is built in a disposable transaction and the whole candidate is checked with the
    /// native encoder, so a refusal or a dry run leaves the project, revision and history
    /// unchanged. The reply is the plan's report under `route` with the revision and, once
    /// applied, the new `wire` ID.
    pub(crate) fn route_wire(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.authorize_command(ROUTE_WIRE)?;
        self.refuse_stale(ROUTE_WIRE, params)?;
        self.validate_project_command(ROUTE_WIRE, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = match params.get("sheet").and_then(Value::as_str) {
            None if project.sheets.len() > 1 => project.sheet_for_terminals(params, ["from", "to"])?,
            sheet => project.resolve_sheet(sheet)?,
        };
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let plan = sheet.plan_pin_route(params)?;
        let mut reply = json!({"route": plan.report(&sheet.electrical_connectivity())});
        let mut transaction = Self {
            project: self.project.clone(),
            libraries: self.libraries.clone(),
            revision: self.revision,
            history_root_revision: self.history_root_revision,
            ..Self::default()
        };
        transaction.apply_to_sheet(ROUTE_WIRE, params)?;
        let candidate = self.retain_allocation_watermark(Arc::new(transaction.open_project()?.clone()));
        crate::persistence::encode_documents(candidate.clone()).map_err(CommandError::InvalidParams)?;
        if params["dry_run"].as_bool() == Some(true) {
            reply["dry_run"] = json!(true);
        } else {
            let ends = plan.terminals.map(WireEndpoint::Terminal);
            let wire = candidate
                .for_sheet(target)
                .and_then(|sheet| sheet.wires.iter().find(|wire| wire.endpoints == ends || wire.endpoints == [ends[1], ends[0]]).map(Wire::id));
            self.publish_change(candidate, transaction.revision);
            self.report_committed(ROUTE_WIRE, params);
            reply["wire"] = json!(wire);
        }
        reply["revision"] = json!(self.revision);
        Ok(reply)
    }

    /// The edit itself, run on a sheet projection inside [`Self::route_wire`]'s transaction:
    /// plan the route again on the same snapshot, which gives the same route, and add the wire.
    /// Its endpoints are stored in terminal order, as `schematic.connect_pins` stores them, with
    /// the bends reversed to match. Healing is not run: the route touches no other wire.
    pub(crate) fn route_wire_edit(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let plan = project.plan_pin_route(params)?;
        let mut endpoints = plan.terminals.map(WireEndpoint::Terminal);
        let mut path = plan.path;
        if endpoints[0] > endpoints[1] {
            endpoints.reverse();
            path.reverse();
        }
        let bends = if path.len() < 2 { None } else { Some(interior(&path)?) };
        let mut project = project.clone();
        Arc::make_mut(&mut project.sheet_mut().wires).push(Wire { ordinal: self.next_object_id()?, endpoints, bends, locked: false });
        project.sheet_mut().connectivity = Arc::default();
        self.change(project)
    }
}

#[cfg(test)]
mod tests;
