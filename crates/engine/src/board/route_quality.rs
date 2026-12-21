//! Read-only route-quality report for routed copper.
//!
//! Design rule checks say whether copper is legal; this report says whether a
//! legal route is reasonable. Per board net it compares the routed length with
//! the pad-to-pad minimum spanning distance and lists closed loops, corners
//! that are not multiples of 45°, acute corners, dangling ends, vias whose
//! copper stays on one layer and via pairs that hop to another layer and back.
//! Every finding names the track, arc or via IDs and a board location, so a
//! caller can rip up exactly those objects. Nothing is edited.
//!
//! The track graph is built per net from routed objects: track and arc ends
//! join a via or a pad land on their layer that their round end cap touches,
//! by the same contact test copper connectivity uses, or the same end point of
//! other copper on that layer. An end that lies on the interior of another
//! straight track splits it into a T-junction. Pours, pad crossings and
//! overlapping collinear copper are not modelled.

use super::{
    arc::{ArcTrack, geometry::ArcGeometry},
    geometry::Contour,
    power::resolve_net_membership,
    track::{Track, Via, linear_copper_touches, round_end, split_lands},
    view::BoardView,
};
use crate::{CommandError, Session, nets::ClassTarget, schematic::Point};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Report detours, loops, off-angle corners, dangling ends and avoidable vias
/// in routed copper, per net, without editing.
pub const ROUTE_QUALITY: &str = "pcb.route_quality_report";

/// Version of the route-quality report contract, raised when the report shape changes.
pub(crate) const REPORT_VERSION: u8 = 1;

/// Findings and net rows listed by default.
pub(crate) const DEFAULT_LIMIT: usize = 100;

/// The most findings and net rows one report lists.
pub(crate) const MAX_LIMIT: usize = 500;

/// A routed length above this multiple of the minimum spanning pad distance is a detour.
const DETOUR_LIMIT: f64 = 1.5;

/// Degrees a corner may differ from a multiple of 45° before it is reported.
const ANGLE_TOLERANCE_DEG: f64 = 0.5;

/// Objects listed per finding before the list is truncated; the total stays reported.
const MAX_FINDING_ITEMS: usize = 32;

/// Finding kinds in report order; the order is part of the contract.
const KINDS: [&str; 7] = ["loop", "detour", "via_pair", "single_layer_via", "acute_corner", "off_angle_corner", "dangling_end"];

/// The stated conventions and thresholds, repeated in every report.
fn conventions() -> Value {
    json!({
        "detour": format!("routed track and arc length above {DETOUR_LIMIT} times the minimum spanning tree of the net's pad centres; assessed only when copper joins every pad and the net has no zone"),
        "loop": "one finding per independent cycle in the net's track graph; the items are the cycle's copper",
        "corners": format!("checked where exactly two straight tracks meet away from pads and vias; acute below 90° interior angle less the tolerance, off-angle when the bend is more than {ANGLE_TOLERANCE_DEG}° from a multiple of 45°; arc ends are not checked"),
        "dangling_end": "a track or arc end that reaches no other copper, pad or via; stub_length_nm walks back to the first junction, pad or via",
        "single_layer_via": "a via whose tracks all lie on one layer, or that carries no track; not assessed on nets with zones",
        "via_pair": "two vias joined by a plain run on another layer, each with one track on a shared layer, so the run could stay on that layer; obstacles are not checked",
        "junctions": "ends join a via or a pad land on their layer that their round end cap of half their width touches, by the copper connectivity contact test (plated barrels count where a layer omits the land), equal points on their layer, or the interior of a straight track on their layer; split pieces keep the trunk's centreline",
        "grouping": "nets are grouped from routed copper and pads only, so a zone fill does not change the report",
        "net_index": "snapshot-local board net membership, valid only for the reported revision",
        "not_modelled": ["zones and pours", "tracks crossing pads", "overlapping collinear copper", "differential pairs"]
    })
}

/// One pad of the net: its address, centre and copper lands.
pub(crate) struct NetPad {
    pub(crate) footprint: String,
    pub(crate) pad: String,
    pub(crate) center: Point,
    /// Per layer group: its copper layers, the land contour and its
    /// `[min_x, min_y, max_x, max_y]` bounds, taken from the contour itself so
    /// polygon strokes and analytic offsets count.
    lands: Vec<(Vec<Uuid>, Contour, [f64; 4])>,
}

impl NetPad {
    /// A pad with its copper contour per layer group, as copper connectivity
    /// resolves it; each contour's own bounds become the cheap test before the
    /// exact one.
    pub(crate) fn new(footprint: String, pad: String, center: Point, lands: Vec<(Vec<Uuid>, Contour)>) -> Self {
        let lands = lands
            .into_iter()
            .map(|(layers, contour)| {
                let bounds = contour.bounds();
                (layers, contour, bounds)
            })
            .collect();
        NetPad { footprint, pad, center, lands }
    }

    /// Whether `end`, a track or arc end cap on `layer`, touches this pad's land
    /// on that layer. The bounds test and the contact test are the ones copper
    /// island building applies, so an end counts here exactly when connectivity
    /// joins that cap to the pad.
    fn touches(&self, layer: Uuid, end: &Contour) -> bool {
        let [left, top, right, bottom] = end.bounds();
        self.lands.iter().any(|(layers, contour, [min_x, min_y, max_x, max_y])| {
            layers.contains(&layer) && *min_x <= right && left <= *max_x && *min_y <= bottom && top <= *max_y && linear_copper_touches(contour, end)
        })
    }
}

/// The routed objects and pads of one net, as the analysis input.
#[derive(Default)]
pub(crate) struct NetCopper<'a> {
    pub(crate) tracks: Vec<&'a Track>,
    pub(crate) arcs: Vec<&'a ArcTrack>,
    pub(crate) vias: Vec<&'a Via>,
    pub(crate) pads: Vec<NetPad>,
}

/// A graph node: a pad, a via, or a free point on one layer.
#[derive(Clone, Copy, PartialEq)]
enum Node {
    Pad(usize),
    Via(usize),
    Point(Uuid, Point),
}

/// A graph edge: one straight piece of a track, or one arc.
struct Edge {
    from: usize,
    to: usize,
    object: Uuid,
    layer: Uuid,
    length_nm: f64,
    /// Geometric ends of a straight piece, `None` for an arc.
    ends: Option<(Point, Point)>,
}

/// One report finding: its kind, location, objects and kind-specific detail.
#[derive(Debug, PartialEq)]
pub(crate) struct Finding {
    pub(crate) kind: &'static str,
    pub(crate) at: Point,
    pub(crate) items: Vec<Uuid>,
    pub(crate) detail: Value,
}

/// The analysis of one net: lengths, detour ratio when assessed, and findings.
pub(crate) struct NetAnalysis {
    pub(crate) routed_length_nm: f64,
    pub(crate) airwire_length_nm: Option<f64>,
    pub(crate) detour_ratio: Option<f64>,
    pub(crate) status: &'static str,
    pub(crate) findings: Vec<Finding>,
}

/// Euclidean distance between two points in nanometres.
fn distance(a: Point, b: Point) -> f64 {
    ((a.x_nm - b.x_nm) as f64).hypot((a.y_nm - b.y_nm) as f64)
}

/// The minimum spanning tree length of `points`, by Prim's algorithm in O(n²).
fn spanning_length(points: &[Point]) -> f64 {
    let Some(&first) = points.first() else { return 0. };
    let mut best: Vec<f64> = points.iter().map(|point| distance(first, *point)).collect();
    let mut joined = vec![false; points.len()];
    joined[0] = true;
    let mut total = 0.;
    for _ in 1..points.len() {
        let Some((next, length)) =
            best.iter().enumerate().filter(|(index, _)| !joined[*index]).min_by(|a, b| a.1.total_cmp(b.1)).map(|(index, length)| (index, *length))
        else {
            break;
        };
        joined[next] = true;
        total += length;
        for (index, slot) in best.iter_mut().enumerate() {
            if !joined[index] {
                *slot = slot.min(distance(points[next], points[index]));
            }
        }
    }
    total
}

/// Where `at` projects onto the segment `a`–`b`, as the parameter `t` and the
/// distance from the centreline; `None` for a zero-length segment.
fn project(a: Point, b: Point, at: Point) -> Option<(f64, f64)> {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0. {
        return None;
    }
    let t = (((at.x_nm - a.x_nm) as f64) * dx + ((at.y_nm - a.y_nm) as f64) * dy) / length_squared;
    let (px, py) = (a.x_nm as f64 + t * dx, a.y_nm as f64 + t * dy);
    Some((t, (at.x_nm as f64 - px).hypot(at.y_nm as f64 - py)))
}

// Counts projection tests in split search, so a test can show the search stays
// local on a large net. The count applies only to the calling test thread.
#[cfg(test)]
std::thread_local! {
    pub(super) static PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Smallest grid cell for split candidates, 1 mm.
const MIN_CELL_NM: f64 = 1_000_000.;

/// Free points and vias bucketed in square cells at least twice the widest
/// split reach, so every node within reach of a track lies in the 3 × 3 cells
/// around some sample taken every half cell along the track.
struct SplitGrid {
    cell_nm: f64,
    cells: std::collections::HashMap<(i64, i64), Vec<usize>>,
}

impl SplitGrid {
    /// Bucket the graph's free points and vias. The cell size follows the
    /// widest track half-width plus via radius in the net.
    fn new(graph: &Graph, net: &NetCopper<'_>) -> Self {
        let half = net.tracks.iter().map(|track| track.width_nm).max().unwrap_or(0) as f64 / 2.;
        let via = net.vias.iter().map(|via| via.diameter_nm).max().unwrap_or(0) as f64 / 2.;
        let cell_nm = MIN_CELL_NM.max(2. * (half + via));
        let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> = std::collections::HashMap::new();
        for (node, kind) in graph.nodes.iter().enumerate() {
            let at = match *kind {
                Node::Point(_, at) => at,
                Node::Via(index) => net.vias[index].at,
                Node::Pad(_) => continue,
            };
            cells.entry(Self::cell(cell_nm, at.x_nm as f64, at.y_nm as f64)).or_default().push(node);
        }
        SplitGrid { cell_nm, cells }
    }

    /// The cell holding a point.
    fn cell(cell_nm: f64, x: f64, y: f64) -> (i64, i64) {
        ((x / cell_nm).floor() as i64, (y / cell_nm).floor() as i64)
    }

    /// Nodes in the cells around the segment `a`–`b`, in ascending node order,
    /// so split order for equal projections matches a full scan.
    fn near(&self, a: Point, b: Point) -> Vec<usize> {
        let length = distance(a, b);
        let steps = (length / (self.cell_nm / 2.)).ceil().max(1.) as i64;
        let mut cells = BTreeSet::new();
        for step in 0..=steps {
            let t = step as f64 / steps as f64;
            let (cx, cy) = Self::cell(self.cell_nm, a.x_nm as f64 + t * (b.x_nm - a.x_nm) as f64, a.y_nm as f64 + t * (b.y_nm - a.y_nm) as f64);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    cells.insert((cx + dx, cy + dy));
                }
            }
        }
        let mut nodes: Vec<usize> = cells.iter().filter_map(|cell| self.cells.get(cell)).flatten().copied().collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }
}

/// The track graph of one net, with node lookup during construction.
struct Graph {
    nodes: Vec<Node>,
    points: BTreeMap<(Uuid, i64, i64), usize>,
    edges: Vec<Edge>,
}

impl Graph {
    /// The node an end of copper on `layer` at `at` joins: the first via whose
    /// pad its round end cap (`half_width_nm` around the end) touches, else the
    /// first pad whose land on that layer the cap touches, else the free point
    /// on that layer. Both contacts use the copper connectivity test.
    fn end_node(&mut self, net: &NetCopper<'_>, layer: Uuid, at: Point, half_width_nm: f64) -> usize {
        let cap = round_end(at, half_width_nm);
        if let Some(index) =
            net.vias.iter().position(|via| via.reaches(layer) && linear_copper_touches(&round_end(via.at, via.diameter_nm as f64 / 2.), &cap))
        {
            return index + net.pads.len();
        }
        if let Some(index) = net.pads.iter().position(|pad| pad.touches(layer, &cap)) {
            return index;
        }
        let next = self.nodes.len();
        *self.points.entry((layer, at.x_nm, at.y_nm)).or_insert_with(|| {
            self.nodes.push(Node::Point(layer, at));
            next
        })
    }

    /// Build the net's graph: pads, then vias, then free points; straight tracks
    /// split where another end on their layer lies within half their width of
    /// the centreline, or where a via pad touches their copper. Split pieces keep
    /// the trunk's centreline geometry; the branch end stays the shared node.
    /// Split candidates come from a uniform grid, so each track tests only the
    /// nodes near it.
    fn build(net: &NetCopper<'_>) -> Self {
        let mut graph = Graph { nodes: Vec::new(), points: BTreeMap::new(), edges: Vec::new() };
        graph.nodes.extend((0..net.pads.len()).map(Node::Pad));
        graph.nodes.extend((0..net.vias.len()).map(Node::Via));
        let track_ends: Vec<(usize, usize)> = net
            .tracks
            .iter()
            .map(|track| {
                let half = track.width_nm as f64 / 2.;
                (graph.end_node(net, track.layer, track.start, half), graph.end_node(net, track.layer, track.end, half))
            })
            .collect();
        let mut arcs: Vec<(usize, usize, f64)> = Vec::new();
        for arc in &net.arcs {
            let length = ArcGeometry::from_track(arc).map_or(distance(arc.start, arc.end), |geometry| geometry.radius() * geometry.sweep());
            let half = arc.width_nm as f64 / 2.;
            arcs.push((graph.end_node(net, arc.layer, arc.start, half), graph.end_node(net, arc.layer, arc.end, half), length));
        }
        let grid = SplitGrid::new(&graph, net);
        for (track, &(start, end)) in net.tracks.iter().zip(&track_ends) {
            let half = track.width_nm as f64 / 2.;
            let mut splits: Vec<(f64, usize, Point)> = Vec::new();
            for node in grid.near(track.start, track.end) {
                let (at, reach) = match graph.nodes[node] {
                    Node::Point(layer, at) if layer == track.layer => (at, half),
                    Node::Via(index) if net.vias[index].reaches(track.layer) => (net.vias[index].at, net.vias[index].diameter_nm as f64 / 2. + half),
                    _ => continue,
                };
                if node == start || node == end {
                    continue;
                }
                #[cfg(test)]
                PROJECTIONS.with(|count| count.set(count.get() + 1));
                if let Some((t, offset)) = project(track.start, track.end, at)
                    && t > 0.
                    && t < 1.
                    && offset <= reach
                {
                    // The piece ends on the trunk's centreline, not at the branch end.
                    let on_line = Point {
                        x_nm: (track.start.x_nm as f64 + t * (track.end.x_nm - track.start.x_nm) as f64).round() as i64,
                        y_nm: (track.start.y_nm as f64 + t * (track.end.y_nm - track.start.y_nm) as f64).round() as i64,
                    };
                    splits.push((t, node, on_line));
                }
            }
            splits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut from = (start, track.start);
            for (_, node, at) in splits.into_iter().chain([(1., end, track.end)]) {
                graph.edges.push(Edge {
                    from: from.0,
                    to: node,
                    object: track.id,
                    layer: track.layer,
                    length_nm: distance(from.1, at),
                    ends: Some((from.1, at)),
                });
                from = (node, at);
            }
        }
        for (arc, (from, to, length_nm)) in net.arcs.iter().zip(arcs) {
            graph.edges.push(Edge { from, to, object: arc.id, layer: arc.layer, length_nm, ends: None });
        }
        graph
    }

    /// Edge indices incident to each node, self loops excluded.
    fn incidence(&self) -> Vec<Vec<usize>> {
        let mut incident = vec![Vec::new(); self.nodes.len()];
        for (index, edge) in self.edges.iter().enumerate().filter(|(_, edge)| edge.from != edge.to) {
            incident[edge.from].push(index);
            incident[edge.to].push(index);
        }
        incident
    }

    /// The other end of `edge` from `node`.
    fn across(&self, edge: usize, node: usize) -> usize {
        let edge = &self.edges[edge];
        if edge.from == node { edge.to } else { edge.from }
    }

    /// The board location of a node.
    fn position(&self, net: &NetCopper<'_>, node: usize) -> Point {
        match self.nodes[node] {
            Node::Pad(index) => net.pads[index].center,
            Node::Via(index) => net.vias[index].at,
            Node::Point(_, at) => at,
        }
    }
}

/// Distinct objects in first-seen order.
fn distinct(objects: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut seen = BTreeSet::new();
    objects.into_iter().filter(|object| seen.insert(*object)).collect()
}

/// One loop finding per independent cycle: a breadth-first spanning forest, and
/// for each edge outside it the tree path between its ends plus that edge.
fn loops(graph: &Graph, incident: &[Vec<usize>], net: &NetCopper<'_>, findings: &mut Vec<Finding>) {
    let mut parent: Vec<Option<(usize, usize)>> = vec![None; graph.nodes.len()];
    let mut depth = vec![usize::MAX; graph.nodes.len()];
    let mut tree = vec![false; graph.edges.len()];
    for root in 0..graph.nodes.len() {
        if depth[root] != usize::MAX {
            continue;
        }
        depth[root] = 0;
        let mut queue = std::collections::VecDeque::from([root]);
        while let Some(node) = queue.pop_front() {
            for &edge in &incident[node] {
                let next = graph.across(edge, node);
                if depth[next] == usize::MAX {
                    depth[next] = depth[node] + 1;
                    parent[next] = Some((node, edge));
                    tree[edge] = true;
                    queue.push_back(next);
                }
            }
        }
    }
    for (index, edge) in graph.edges.iter().enumerate() {
        if tree[index] || edge.from == edge.to {
            continue;
        }
        let (mut a, mut b) = (edge.from, edge.to);
        let (mut left, mut right) = (Vec::new(), Vec::new());
        while a != b {
            if depth[a] >= depth[b] {
                let Some((up, via)) = parent[a] else { break };
                left.push(via);
                a = up;
            } else {
                let Some((up, via)) = parent[b] else { break };
                right.push(via);
                b = up;
            }
        }
        right.reverse();
        // Sum the cycle's own edges; a track split into pieces counts only the pieces on the cycle.
        let cycle: Vec<usize> = std::iter::once(index).chain(left).chain(right).collect();
        let length_nm: f64 = cycle.iter().map(|edge| graph.edges[*edge].length_nm).sum();
        let items = distinct(cycle.iter().map(|edge| graph.edges[*edge].object));
        let at = graph.position(net, edge.from);
        findings.push(Finding { kind: "loop", at, items, detail: json!({"length_nm": length_nm.round() as i64}) });
    }
}

/// Corner findings at free points where exactly two straight pieces meet. Each
/// piece's direction runs from its own end at the node, which for a split piece
/// is on the trunk's centreline rather than at the node's point.
fn corners(graph: &Graph, incident: &[Vec<usize>], findings: &mut Vec<Finding>) {
    for (node, kind) in graph.nodes.iter().enumerate() {
        let Node::Point(_, at) = *kind else { continue };
        let [first, second] = incident[node][..] else { continue };
        let direction = |edge: usize| -> Option<(f64, f64)> {
            let (a, b) = graph.edges[edge].ends?;
            let (near, far) = if graph.edges[edge].from == node { (a, b) } else { (b, a) };
            Some(((far.x_nm - near.x_nm) as f64, (far.y_nm - near.y_nm) as f64))
        };
        let (Some(u), Some(v)) = (direction(first), direction(second)) else { continue };
        let (length_u, length_v) = (u.0.hypot(u.1), v.0.hypot(v.1));
        if length_u == 0. || length_v == 0. {
            continue;
        }
        let interior = ((u.0 * v.0 + u.1 * v.1) / (length_u * length_v)).clamp(-1., 1.).acos().to_degrees();
        let bend = 180. - interior;
        let off = bend % 45.;
        let kind = if interior < 90. - ANGLE_TOLERANCE_DEG {
            "acute_corner"
        } else if off.min(45. - off) > ANGLE_TOLERANCE_DEG {
            "off_angle_corner"
        } else {
            continue;
        };
        let items = distinct([graph.edges[first].object, graph.edges[second].object]);
        let round = |degrees: f64| (degrees * 10.).round() / 10.;
        findings.push(Finding { kind, at, items, detail: json!({"interior_deg": round(interior), "bend_deg": round(bend)}) });
    }
}

/// Dangling-end findings: free points with one piece of copper, with the stub
/// walked back to the first junction, pad or via.
fn dangling(graph: &Graph, incident: &[Vec<usize>], findings: &mut Vec<Finding>) {
    for (node, kind) in graph.nodes.iter().enumerate() {
        let Node::Point(_, at) = *kind else { continue };
        let [edge] = incident[node][..] else { continue };
        let (mut current, mut edge) = (node, edge);
        let mut objects = Vec::new();
        let mut length_nm = 0.;
        for _ in 0..graph.edges.len() {
            objects.push(graph.edges[edge].object);
            length_nm += graph.edges[edge].length_nm;
            current = graph.across(edge, current);
            match (graph.nodes[current], &incident[current][..]) {
                (Node::Point(..), &[a, b]) => edge = if a == edge { b } else { a },
                _ => break,
            }
        }
        findings.push(Finding { kind: "dangling_end", at, items: distinct(objects), detail: json!({"stub_length_nm": length_nm.round() as i64}) });
    }
}

/// Via findings: vias whose tracks all lie on one layer, unless `zoned` says a
/// zone may join them, and pairs of vias joined by a plain run on another layer
/// whose remaining tracks share a layer.
fn vias(graph: &Graph, incident: &[Vec<usize>], net: &NetCopper<'_>, zoned: bool, findings: &mut Vec<Finding>) {
    let first_via = net.pads.len();
    for (index, via) in net.vias.iter().enumerate() {
        let node = first_via + index;
        let layers: BTreeSet<Uuid> = incident[node].iter().map(|edge| graph.edges[*edge].layer).collect();
        if layers.len() <= 1 {
            if zoned {
                continue;
            }
            let items = distinct(std::iter::once(via.id).chain(incident[node].iter().map(|edge| graph.edges[*edge].object)));
            findings.push(Finding { kind: "single_layer_via", at: via.at, items, detail: json!({"tracks": incident[node].len(), "layers": layers}) });
            continue;
        }
        let [a, b] = incident[node][..] else { continue };
        let mut reported = None;
        for (hop, stay) in [(a, b), (b, a)] {
            let (hop_layer, stay_layer) = (graph.edges[hop].layer, graph.edges[stay].layer);
            let (mut current, mut edge) = (node, hop);
            let mut run = Vec::new();
            let mut length_nm = 0.;
            for _ in 0..graph.edges.len() {
                run.push(graph.edges[edge].object);
                length_nm += graph.edges[edge].length_nm;
                current = graph.across(edge, current);
                match (graph.nodes[current], &incident[current][..]) {
                    (Node::Point(layer, _), &[x, y]) if layer == hop_layer => edge = if x == edge { y } else { x },
                    _ => break,
                }
            }
            let Node::Via(other) = graph.nodes[current] else { continue };
            // Report each pair once, from the via that comes first in board order.
            if other <= index {
                continue;
            }
            let [x, y] = incident[current][..] else { continue };
            let exit = if x == edge { y } else { x };
            if graph.edges[exit].layer != stay_layer || graph.edges[edge].layer != hop_layer {
                continue;
            }
            // Two parallel runs to the same via are one pair.
            if reported == Some(other) {
                continue;
            }
            reported = Some(other);
            let items = distinct([via.id, net.vias[other].id].into_iter().chain(run));
            // Located at the via with the least x, then y, so the location does not follow ID order.
            let at = [via.at, net.vias[other].at].into_iter().min_by_key(|at| (at.x_nm, at.y_nm)).unwrap_or(via.at);
            findings.push(Finding {
                kind: "via_pair",
                at,
                items,
                detail: json!({"hop_layer": hop_layer, "stay_layer": stay_layer, "hop_length_nm": length_nm.round() as i64}),
            });
        }
    }
}

/// Analyze one net. `complete` says routed copper joins every pad of the net,
/// and `zoned` that the net has a zone, which suppresses the detour and
/// single-layer via assessments.
pub(crate) fn analyze(net: &NetCopper<'_>, complete: bool, zoned: bool) -> NetAnalysis {
    let graph = Graph::build(net);
    let incident = graph.incidence();
    let routed_length_nm: f64 = graph.edges.iter().map(|edge| edge.length_nm).sum();
    let mut findings = Vec::new();
    loops(&graph, &incident, net, &mut findings);
    let centers: Vec<Point> = net.pads.iter().map(|pad| pad.center).collect();
    let airwire = (centers.len() >= 2).then(|| spanning_length(&centers));
    let status = match () {
        _ if centers.len() < 2 => "fewer_than_two_pads",
        _ if zoned => "zone",
        _ if !complete => "incomplete",
        _ => "complete",
    };
    let detour_ratio = airwire.filter(|length| status == "complete" && *length > 0.).map(|length| routed_length_nm / length);
    if let Some(ratio) = detour_ratio.filter(|ratio| *ratio > DETOUR_LIMIT) {
        let objects = distinct(graph.edges.iter().map(|edge| edge.object));
        findings.push(Finding {
            kind: "detour",
            // The leftmost pad, then the topmost, so the location does not follow footprint order.
            at: centers.iter().copied().min_by_key(|center| (center.x_nm, center.y_nm)).unwrap_or(centers[0]),
            items: objects,
            detail: json!({
                "ratio": (ratio * 1000.).round() / 1000.,
                "routed_length_nm": routed_length_nm.round() as i64,
                "airwire_length_nm": airwire.map(|length| length.round() as i64)
            }),
        });
    }
    vias(&graph, &incident, net, zoned, &mut findings);
    corners(&graph, &incident, &mut findings);
    dangling(&graph, &incident, &mut findings);
    NetAnalysis { routed_length_nm, airwire_length_nm: airwire, detour_ratio, status, findings }
}

/// Parse an optional `[min_x, min_y, max_x, max_y]` region.
fn region(params: &Value) -> Result<Option<[i64; 4]>, CommandError> {
    params
        .get("region")
        .map(|value| super::fill::inspect::parse_region(value).map_err(|reason| CommandError::InvalidParams(format!("`region` {reason}"))))
        .transpose()
}

/// The finding order: kind, then net name, then location, then first object.
fn kind_rank(kind: &str) -> usize {
    KINDS.iter().position(|known| *known == kind).unwrap_or(KINDS.len())
}

impl<'a> BoardView<'a> {
    /// Group routed copper and pads by board net membership. `only` restricts the
    /// result to one membership. Objects on islands without one unambiguous net
    /// are counted, not analyzed. Returns the nets, the island each pad joins,
    /// and the unassigned object count.
    #[allow(clippy::type_complexity)]
    fn route_quality_nets(
        self,
        only: Option<usize>,
    ) -> Result<(BTreeMap<usize, NetCopper<'a>>, BTreeMap<(String, String), usize>, usize), CommandError> {
        // Routed copper only: a poured zone must not change which net a track joins.
        let presentation = self.routed_copper_presentation().map_err(CommandError::Unavailable)?;
        let membership =
            |id: &Uuid| presentation.copper.island_for(id).and_then(|island| presentation.net_memberships.get(island).copied().flatten());
        let wanted = |member: usize| only.is_none_or(|only| only == member);
        let mut nets: BTreeMap<usize, NetCopper<'a>> = BTreeMap::new();
        let mut unassigned = 0;
        for track in self.tracks() {
            match membership(&track.id) {
                Some(member) if wanted(member) => nets.entry(member).or_default().tracks.push(track),
                Some(_) => {}
                None => unassigned += 1,
            }
        }
        for arc in self.arc_tracks() {
            match membership(&arc.id) {
                Some(member) if wanted(member) => nets.entry(member).or_default().arcs.push(arc),
                Some(_) => {}
                None => unassigned += 1,
            }
        }
        for via in self.vias() {
            match membership(&via.id) {
                Some(member) if wanted(member) => nets.entry(member).or_default().vias.push(via),
                Some(_) => {}
                None => unassigned += 1,
            }
        }
        if let Some(only) = only {
            nets.entry(only).or_default();
        }
        for footprint in self.footprints() {
            for pad in footprint.pads {
                let Some(member) = pad.net_membership.filter(|member| nets.contains_key(member)) else { continue };
                let (number, center) = (pad.number.clone(), pad.center);
                // The lands copper connectivity builds: per-layer overrides, and the
                // plated barrel on layers whose land is omitted.
                let lands = split_lands(&footprint.id, pad).map(|land| (land.layers.clone(), land.contour())).collect();
                if let Some(net) = nets.get_mut(&member) {
                    net.pads.push(NetPad::new(footprint.id.clone(), number, center, lands));
                }
            }
        }
        let islands = presentation.copper.pads;
        Ok((nets, islands, unassigned))
    }
}

impl Session {
    /// Report route quality for one net or the whole board without changing
    /// revision, history or saved bytes.
    ///
    /// `target` restricts the report to one scoped net; `region` keeps findings
    /// whose location lies in the box; `limit` (default 100, at most 500) bounds
    /// both the findings and the net rows, with totals and omitted counts
    /// reported. Boards with teardrops are refused as unavailable. The result
    /// remains available when MCP suppresses ordinary project inspection.
    pub(crate) fn route_quality_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let only = match params.get("target") {
            Some(target) => Some(resolve_net_membership(project, view, &ClassTarget::parse(target)?)?.0),
            None => None,
        };
        let region = region(params)?;
        let limit = match params.get("limit") {
            Some(value) => value
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| CommandError::InvalidParams(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}.")))?,
            None => DEFAULT_LIMIT,
        };
        let (nets, islands, unassigned) = view.route_quality_nets(only)?;
        let zoned: BTreeSet<usize> = if view.zones().is_empty() {
            BTreeSet::new()
        } else {
            let intent = project.accepted_net_memberships();
            view.zones().iter().filter_map(|zone| intent.ids.get(&zone.net).copied()).collect()
        };
        let mut rows = Vec::new();
        let mut findings: Vec<((String, usize), Finding)> = Vec::new();
        for (member, net) in &nets {
            let pad_islands: BTreeSet<Option<usize>> =
                net.pads.iter().map(|pad| islands.get(&(pad.footprint.clone(), pad.pad.clone())).copied()).collect();
            let complete = pad_islands.len() == 1 && !pad_islands.contains(&None);
            let analysis = analyze(net, complete, zoned.contains(member));
            let name = view.net_membership_name(*member).unwrap_or_default();
            rows.push(json!({
                "name": name,
                "net_index": member,
                "pads": net.pads.len(),
                "tracks": net.tracks.len(),
                "arcs": net.arcs.len(),
                "vias": net.vias.len(),
                "routed_length_nm": analysis.routed_length_nm.round() as i64,
                "airwire_length_nm": analysis.airwire_length_nm.map(|length| length.round() as i64),
                "detour_ratio": analysis.detour_ratio.map(|ratio| (ratio * 1000.).round() / 1000.),
                "status": analysis.status,
                "findings": analysis.findings.len()
            }));
            findings.extend(analysis.findings.into_iter().map(|finding| ((name.clone(), *member), finding)));
        }
        if let Some([min_x, min_y, max_x, max_y]) = region {
            findings.retain(|(_, finding)| (min_x..=max_x).contains(&finding.at.x_nm) && (min_y..=max_y).contains(&finding.at.y_nm));
        }
        findings.sort_by(|(name_a, a), (name_b, b)| {
            (kind_rank(a.kind), name_a, a.at.x_nm, a.at.y_nm, &a.items).cmp(&(kind_rank(b.kind), name_b, b.at.x_nm, b.at.y_nm, &b.items))
        });
        rows.sort_by(|a, b| (a["name"].as_str(), a["net_index"].as_u64()).cmp(&(b["name"].as_str(), b["net_index"].as_u64())));
        let mut counts: BTreeMap<&str, usize> = KINDS.iter().map(|kind| (*kind, 0)).collect();
        for (_, finding) in &findings {
            *counts.entry(finding.kind).or_default() += 1;
        }
        let (finding_total, net_total) = (findings.len(), rows.len());
        let listed: Vec<Value> = findings
            .into_iter()
            .take(limit)
            .map(|((net, net_index), finding)| {
                json!({
                    "kind": finding.kind,
                    "net": net,
                    "net_index": net_index,
                    "at": finding.at,
                    "items": finding.items.iter().take(MAX_FINDING_ITEMS).collect::<Vec<_>>(),
                    "item_total": finding.items.len(),
                    "detail": finding.detail
                })
            })
            .collect();
        rows.truncate(limit);
        Ok(json!({
            "revision": self.revision(),
            "route_quality": {
                "version": REPORT_VERSION,
                "board": board,
                "target": params.get("target"),
                "region": params.get("region"),
                "nets": rows,
                "net_total": net_total,
                "nets_omitted": net_total - net_total.min(limit),
                "findings": listed,
                "finding_total": finding_total,
                "findings_omitted": finding_total - finding_total.min(limit),
                "counts": counts,
                "unassigned_objects": unassigned,
                "conventions": conventions()
            }
        }))
    }
}

#[cfg(test)]
mod tests;
