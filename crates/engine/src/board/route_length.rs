//! Read-only routed-length measurement for one addressed net.
//!
//! The measurement reuses the voltage-drop copper topology
//! ([`super::power::voltage_drop::graph::topology`]) without joining zones, so contacts,
//! track splits at junctions, arcs and via barrels resolve exactly as they do for
//! the drop analysis. It reports the net's routed length per copper layer with
//! via barrels per layer pair, and optionally the routed path between two pads of
//! the net with the stubs that leave it. Lengths it cannot define — copper joined
//! through a pour, parallel routes, unplaceable contacts — are explicit statuses
//! with reasons, never guesses.

mod fault;

use super::{
    power::{
        pad_name, resolve_net_membership, resolve_net_membership_using,
        voltage_drop::graph::{self, EdgeKind, Topology, ZoneCopper},
    },
    view::{BoardView, NetCounterparts},
};
use crate::{CommandError, Project, Session, nets::ClassTarget};
use serde_json::{Value, json};
use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, BTreeSet, BinaryHeap},
};
use uuid::Uuid;

/// Measure one addressed net's routed copper length, and optionally the routed
/// length between two of its pads.
pub const MEASURE_ROUTES: &str = "pcb.measure_routes";

/// Version of the route-length report contract, raised when the report shape changes.
pub(crate) const REPORT_VERSION: u8 = 1;

/// Path objects a command reply lists before the list is truncated; the total stays reported.
/// Internal measurements keep every object ([`cap_path_objects`] applies the cap on output).
const MAX_PATH_OBJECTS: usize = 1000;

/// Stubs listed before the list is truncated; the total stays reported.
const MAX_STUBS: usize = 100;

/// Objects listed per stub before that stub's list is truncated.
const MAX_STUB_OBJECTS: usize = 32;

/// The stated measurement conventions, repeated in every report.
fn conventions() -> Value {
    json!({
        "pad_entry": "a track or arc ending inside a pad or via is measured from its own end; the pad centre and the land's own copper are not counted, while track pieces drawn wholly inside the land on the way to the route's end are",
        "arcs": "arc tracks count their swept centerline length",
        "junctions": "tracks split where another track meets them, so a T-junction counts each side once",
        "via_barrels": "reported separately per contacted layer pair from the stackup distance; null when a stratum between the layers has no thickness; with_vias_nm adds them",
        "zones": "zone copper is not routed length; a path whose copper touches a same-net zone is ambiguous, judged by the zone's current fill or, while no fill is current, by its outline on the zone's layers",
        "stubs": "branches that leave the path at an interior junction; branches at the end pads are other connections and are not listed"
    })
}

/// A path length for the shortest-path queue, ordered by total comparison.
#[derive(Clone, Copy, PartialEq)]
struct Length(f64);

impl Eq for Length {}

impl PartialOrd for Length {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Length {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Copper length totals in report order, keyed by layer.
#[derive(Default)]
struct LayerTotals {
    length_nm: f64,
    tracks: usize,
    arcs: usize,
}

/// Layer rows in the given order (stackup order, top first) for the layers that carry length.
fn layer_rows(totals: &BTreeMap<Uuid, LayerTotals>, layers: &[(Uuid, String)]) -> Vec<Value> {
    layers
        .iter()
        .filter_map(|(id, name)| {
            totals.get(id).map(
                |total| json!({"layer": id, "name": name, "length_nm": total.length_nm.round() as i64, "tracks": total.tracks, "arcs": total.arcs}),
            )
        })
        .collect()
}

/// The name of one layer for barrel rows, empty when the layer is not on the board.
fn layer_name(layers: &[(Uuid, String)], id: Uuid) -> &str {
    layers.iter().find(|(layer, _)| *layer == id).map_or("", |(_, name)| name.as_str())
}

/// Sum two barrel lengths, unknown when either is unknown.
fn add_height(total: Option<i64>, height: Option<i64>) -> Option<i64> {
    total.zip(height).map(|(total, height)| total + height)
}

/// The whole net's routed length: tracks and arcs per layer, via count and the
/// barrel span of every via between its outermost contacted layers, grouped by
/// layer pair. A capped net still reports its tracks and vias. When the cap or a
/// refused contact leaves contacts unresolved, the refusal is named in `reasons`
/// and the barrel totals are `null`; track lengths stay numeric.
fn net_report(topology: &Topology, layers: &[(Uuid, String)]) -> Value {
    let mut totals: BTreeMap<Uuid, LayerTotals> = BTreeMap::new();
    for track in &topology.tracks {
        let total = totals.entry(track.layer).or_default();
        total.length_nm += track.length_nm;
        match track.kind {
            EdgeKind::Arc => total.arcs += 1,
            _ => total.tracks += 1,
        }
    }
    let length_nm: f64 = topology.tracks.iter().map(|track| track.length_nm).sum();
    let mut reasons: Vec<String> = Vec::new();
    let mut spans: BTreeMap<(Uuid, Uuid), (usize, Option<i64>)> = BTreeMap::new();
    let mut unspanned = 0;
    for via in &topology.vias {
        let (Some(&upper), Some(&lower)) = (via.contacted.first(), via.contacted.last()) else {
            unspanned += 1;
            continue;
        };
        if upper == lower {
            unspanned += 1;
            continue;
        }
        let height = topology.stackup.distance(upper, lower);
        let span = spans.entry((upper, lower)).or_insert((0, Some(0)));
        span.0 += 1;
        span.1 = add_height(span.1, height);
    }
    // A refused contact (or the cap) can leave a via layer unjoined, so the spans and
    // the unspanned count are incomplete: name the refusal and leave the totals unknown.
    let contacts_resolved = topology.refusals().is_empty();
    if !contacts_resolved {
        reasons.extend(topology.refusals().iter().cloned());
        reasons.push("some copper contacts are unresolved, so via barrel totals are unknown".into());
    }
    if spans.values().any(|(_, length)| length.is_none()) {
        reasons.push("a via barrel's layer distance is unspecified in the stackup".into());
    }
    let barrel_length =
        if contacts_resolved { spans.values().try_fold(0_i64, |total, (_, length)| length.map(|length| total + length)) } else { None };
    let barrel_rows: Vec<Value> = spans
        .iter()
        .map(|((upper, lower), (count, length))| {
            json!({
                "layers": [{"layer": upper, "name": layer_name(layers, *upper)}, {"layer": lower, "name": layer_name(layers, *lower)}],
                "vias": count,
                "length_nm": length
            })
        })
        .collect();
    json!({
        "length_nm": length_nm.round() as i64,
        "layers": layer_rows(&totals, layers),
        "tracks": topology.tracks.iter().filter(|track| track.kind == EdgeKind::Track).count(),
        "arcs": topology.tracks.iter().filter(|track| track.kind == EdgeKind::Arc).count(),
        "vias": topology.vias.len(),
        "unspanned_vias": unspanned,
        "via_barrels": barrel_rows,
        "barrel_length_nm": barrel_length,
        "with_vias_nm": barrel_length.map(|barrels| length_nm.round() as i64 + barrels),
        "reasons": reasons,
        "notes": topology.reasons()
    })
}

/// A path report that measured nothing, with its status and reasons.
fn unmeasured(status: &str, reasons: Vec<String>) -> Value {
    json!({"status": status, "reasons": reasons})
}

/// [`unmeasured`] with the place on the board that stops the measurement (see [`fault`]).
fn unmeasured_at(status: &str, reason: &str, fault: Value) -> Value {
    json!({"status": status, "reasons": [reason], "fault": fault})
}

/// One edge of the compacted path graph: its ends and the topology edge it came from.
type PathEdge = (usize, usize, usize);

/// The routed path between two pads of the net.
///
/// The path is the shortest copper route through the zone-free topology, with
/// via barrels weighted by their stackup distance (zero when unknown). It is
/// `measured` only when it is the only route: any copper outside the path that
/// joins two of its junctions makes it `ambiguous`, as does any path or stub
/// copper a same-net zone touches. Pads with no copper route are
/// `not_connected`, unless a zone touches the copper on both sides, which is
/// `ambiguous` because a pour may join them. Zone contact comes from
/// [`Topology::zone_touched`]: the current fill, or zone outlines while no fill is
/// current. Outlines err towards `ambiguous`, so a refill can make such a path
/// `measured`.
/// Model refusals from the topology are `unsupported`. Pads off the net are a
/// `NotFound` error.
///
/// A measured report lists every path object in `objects`, so internal callers (matching-group
/// members, the length tuner) see the whole path; a command reply caps the list with
/// [`cap_path_objects`], and `object_total` keeps the full count.
fn path_report(view: BoardView<'_>, topology: &mut Topology, from: &str, to: &str, layers: &[(Uuid, String)]) -> Result<Value, CommandError> {
    path_walk(view, topology, from, to, layers).map(|(report, _)| report)
}

/// One track, arc or via barrel step of a measured path, in walking order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WalkedEdge {
    /// The track, arc or via the step crosses.
    pub object: Uuid,
    /// The stretch of the object walked, from where the step enters it to where it leaves, in
    /// the units of [`graph::CopperEdge::span`]: a step that walks a track or arc against its
    /// authored direction has the larger value first, and a path that meets a track partway
    /// along walks only part of it. `[0, 0]` for a barrel.
    pub span: [f64; 2],
}

/// [`path_report`] with the steps of a measured path in walking order; the steps are empty
/// unless the report is `measured`.
fn path_walk(
    view: BoardView<'_>,
    topology: &mut Topology,
    from: &str,
    to: &str,
    layers: &[(Uuid, String)],
) -> Result<(Value, Vec<WalkedEdge>), CommandError> {
    let indexed: Vec<PathEdge> = topology.edges.iter().enumerate().map(|(index, edge)| (edge.from, edge.to, index)).collect();
    let (node_count, edges, pads) = topology.compact(indexed);
    let (Some(&source), Some(&sink)) = (pads.get(from), pads.get(to)) else {
        return Err(CommandError::NotFound("A from or to pad is not on the addressed net.".into()));
    };
    if !topology.refusals().is_empty() {
        return Ok((unmeasured("unsupported", topology.refusals().to_vec()), Vec::new()));
    }
    let mut adjacency: Vec<Vec<(usize, usize)>> = vec![Vec::new(); node_count];
    for (index, (from, to, _)) in edges.iter().enumerate() {
        adjacency[*from].push((*to, index));
        adjacency[*to].push((*from, index));
    }
    let weight = |index: usize| -> f64 {
        let edge = &topology.edges[edges[index].2];
        match edge.kind {
            EdgeKind::ViaBarrel => edge.height_nm.unwrap_or(0) as f64,
            _ => edge.length_nm,
        }
    };
    let pad_names: BTreeMap<usize, Vec<&str>> = pads.iter().fold(BTreeMap::new(), |mut names, (name, node)| {
        names.entry(*node).or_default().push(name.as_str());
        names
    });
    let zone_touched = topology.zone_touched.clone();
    let touches_zone = |names: &[String]| names.iter().any(|name| zone_touched.contains(name));

    // Shortest copper route by length.
    let mut distance = vec![f64::INFINITY; node_count];
    let mut previous: Vec<Option<(usize, usize)>> = vec![None; node_count];
    let mut queue = BinaryHeap::new();
    distance[source] = 0.;
    queue.push(Reverse((Length(0.), source)));
    while let Some(Reverse((Length(reached), node))) = queue.pop() {
        if reached > distance[node] {
            continue;
        }
        for &(next, index) in &adjacency[node] {
            let candidate = reached + weight(index);
            if candidate < distance[next] {
                distance[next] = candidate;
                previous[next] = Some((node, index));
                queue.push(Reverse((Length(candidate), next)));
            }
        }
    }
    if distance[sink].is_infinite() {
        // A zone pour can still join the pads, but only when the copper on both sides
        // reaches a same-net zone; one side alone in a pour leaves the other unconnected.
        let names_of = |start: usize| {
            let mut seen = vec![false; node_count];
            let mut stack = vec![start];
            let mut names: Vec<String> = Vec::new();
            while let Some(node) = stack.pop() {
                if std::mem::replace(&mut seen[node], true) {
                    continue;
                }
                names.extend(pad_names.get(&node).into_iter().flatten().map(|name| (*name).to_owned()));
                for &(next, index) in &adjacency[node] {
                    names.push(topology.edges[edges[index].2].object.to_string());
                    stack.push(next);
                }
            }
            names
        };
        let sides = [names_of(source), names_of(sink)];
        if sides.iter().all(|names| touches_zone(names)) {
            let reason = "the copper at both pads touches a same-net zone, so they may be connected only through a pour, which has no routed length";
            return Ok((unmeasured_at("ambiguous", reason, fault::zone(&zone_touched, sides.iter().flatten())), Vec::new()));
        }
        let gap = fault::gap(view, topology, &edges, &adjacency, [(source, from), (sink, to)]);
        return Ok((unmeasured_at("not_connected", "no routed copper joins the two pads", gap), Vec::new()));
    }

    // The path from source to sink as (edge, entered-from node) in walking order.
    let mut steps: Vec<(usize, usize)> = Vec::new();
    let mut node = sink;
    while let Some((before, index)) = previous[node] {
        steps.push((index, before));
        node = before;
    }
    steps.reverse();
    let mut path_position: BTreeMap<usize, usize> = BTreeMap::new();
    path_position.insert(source, 0);
    let step_barrels = step_barrels(topology, &edges, &steps);
    let mut offsets = vec![0.];
    for (position, &(index, before)) in steps.iter().enumerate() {
        let (from, to, original) = edges[index];
        path_position.insert(if from == before { to } else { from }, position + 1);
        let step = match topology.edges[original].kind {
            EdgeKind::ViaBarrel => step_barrels[position].unwrap_or(0) as f64,
            _ => topology.edges[original].length_nm,
        };
        offsets.push(offsets[position] + step);
    }
    let last = steps.len();
    let on_path: BTreeSet<usize> = steps.iter().map(|(index, _)| *index).collect();

    // Copper hanging off each junction: stubs at interior junctions, and any
    // component that reaches a second junction is a parallel route.
    let mut visited = vec![false; edges.len()];
    let mut parallel: Option<(BTreeSet<usize>, Vec<Uuid>)> = None;
    let mut stubs: Vec<Value> = Vec::new();
    let mut stub_objects: Vec<String> = Vec::new();
    let mut stub_count = 0;
    let mut path_nodes: Vec<(usize, usize)> = path_position.iter().map(|(node, position)| (*position, *node)).collect();
    path_nodes.sort();
    for &(position, node) in &path_nodes {
        for &(_, start) in &adjacency[node] {
            if on_path.contains(&start) || visited[start] {
                continue;
            }
            let mut length_nm = 0.;
            let mut barrel_spans: BTreeMap<Uuid, (Uuid, Uuid)> = BTreeMap::new();
            let mut objects: Vec<Uuid> = Vec::new();
            let mut reached_pads: Vec<String> = Vec::new();
            let mut meets: BTreeSet<usize> = BTreeSet::from([node]);
            let mut pending = vec![start];
            visited[start] = true;
            while let Some(index) = pending.pop() {
                let (from, to, original) = edges[index];
                let edge = &topology.edges[original];
                match edge.kind {
                    EdgeKind::ViaBarrel => widen_span(&mut barrel_spans, topology, edge.object, edge.layer, edge.barrel_to.unwrap_or(edge.layer)),
                    _ => length_nm += edge.length_nm,
                }
                if !objects.contains(&edge.object) {
                    objects.push(edge.object);
                }
                for end in [from, to] {
                    if let Some(&other) = path_position.get(&end) {
                        if other != position {
                            meets.insert(end);
                        }
                        continue;
                    }
                    reached_pads.extend(pad_names.get(&end).into_iter().flatten().map(|name| (*name).to_owned()));
                    for &(_, next) in &adjacency[end] {
                        if !on_path.contains(&next) && !visited[next] {
                            visited[next] = true;
                            pending.push(next);
                        }
                    }
                }
            }
            if parallel.is_none() && meets.len() > 1 {
                parallel = Some((meets, objects.clone()));
            }
            let barrel_nm =
                barrel_spans.values().try_fold(0_i64, |total, (upper, lower)| topology.stackup.distance(*upper, *lower).map(|height| total + height));
            // Every branch joins the zone check: two end-pad branches touching one
            // pour connect the pads around the path, though they are not stubs.
            stub_objects.extend(objects.iter().map(Uuid::to_string));
            stub_objects.extend(reached_pads.iter().cloned());
            if position == 0 || position == last {
                continue;
            }
            stub_count += 1;
            if stubs.len() < MAX_STUBS {
                reached_pads.sort();
                reached_pads.dedup();
                stubs.push(json!({
                    "offset_nm": offsets[position].round() as i64,
                    "length_nm": length_nm.round() as i64,
                    "barrel_length_nm": barrel_nm,
                    "pads": reached_pads.iter().map(|name| pad_value(name)).collect::<Vec<_>>(),
                    "objects": objects.iter().take(MAX_STUB_OBJECTS).collect::<Vec<_>>(),
                    "object_total": objects.len()
                }));
            }
        }
    }
    if let Some((meets, objects)) = parallel {
        let reason = "parallel or overlapping copper joins two points of the path, so the routed length between the pads is not unique";
        return Ok((unmeasured_at("ambiguous", reason, fault::parallel(topology, &edges, &meets, &objects)), Vec::new()));
    }
    let path_objects: Vec<Uuid> = steps.iter().map(|(index, _)| topology.edges[edges[*index].2].object).fold(Vec::new(), |mut objects, object| {
        if objects.last() != Some(&object) {
            objects.push(object);
        }
        objects
    });
    let path_pads = path_nodes.iter().flat_map(|(_, node)| pad_names.get(node).into_iter().flatten().map(|name| (*name).to_owned()));
    let zone_check: Vec<String> = path_objects.iter().map(Uuid::to_string).chain(path_pads).chain(stub_objects).collect();
    if touches_zone(&zone_check) {
        let reason = "the path or copper branching from it touches a same-net zone, which has no routed length";
        return Ok((unmeasured_at("ambiguous", reason, fault::zone(&zone_touched, &zone_check)), Vec::new()));
    }

    // Measured: per-layer lengths and the vias crossed, in walking order.
    let mut totals: BTreeMap<Uuid, LayerTotals> = BTreeMap::new();
    let mut counted: BTreeSet<Uuid> = BTreeSet::new();
    let mut length_nm = 0.;
    let mut barrel_nm = Some(0_i64);
    let mut vias: Vec<Value> = Vec::new();
    let mut crossing: Option<(Uuid, Uuid, Uuid, Option<i64>)> = None;
    let flush = |crossing: &mut Option<(Uuid, Uuid, Uuid, Option<i64>)>, vias: &mut Vec<Value>| {
        if let Some((via, enter, exit, height)) = crossing.take() {
            vias.push(json!({
                "via": via,
                "layers": [{"layer": enter, "name": layer_name(layers, enter)}, {"layer": exit, "name": layer_name(layers, exit)}],
                "length_nm": height
            }));
        }
    };
    for (position, &(index, before)) in steps.iter().enumerate() {
        let (from, _, original) = edges[index];
        let edge = &topology.edges[original];
        match edge.kind {
            EdgeKind::ViaBarrel => {
                let lower = edge.barrel_to.unwrap_or(edge.layer);
                let (enter, exit) = if from == before { (edge.layer, lower) } else { (lower, edge.layer) };
                let step = step_barrels[position];
                barrel_nm = add_height(barrel_nm, step);
                match &mut crossing {
                    Some((via, _, current_exit, height)) if *via == edge.object => {
                        *current_exit = exit;
                        *height = add_height(*height, step);
                    }
                    _ => {
                        flush(&mut crossing, &mut vias);
                        crossing = Some((edge.object, enter, exit, step));
                    }
                }
            }
            kind => {
                flush(&mut crossing, &mut vias);
                length_nm += edge.length_nm;
                let total = totals.entry(edge.layer).or_default();
                total.length_nm += edge.length_nm;
                if counted.insert(edge.object) {
                    if kind == EdgeKind::Arc {
                        total.arcs += 1;
                    } else {
                        total.tracks += 1;
                    }
                }
            }
        }
    }
    flush(&mut crossing, &mut vias);
    let mut reasons: Vec<String> = Vec::new();
    if barrel_nm.is_none() {
        reasons.push("a via barrel's layer distance is unspecified in the stackup".into());
    }
    let walked: Vec<WalkedEdge> = steps
        .iter()
        .map(|&(index, before)| {
            let (from, _, original) = edges[index];
            let edge = &topology.edges[original];
            let span = if from == before { edge.span } else { [edge.span[1], edge.span[0]] };
            WalkedEdge { object: edge.object, span }
        })
        .collect();
    let length = length_nm.round() as i64;
    let report = json!({
        "status": "measured",
        "reasons": reasons,
        "length_nm": length,
        "layers": layer_rows(&totals, layers),
        "vias": vias,
        "barrel_length_nm": barrel_nm,
        "with_vias_nm": barrel_nm.map(|barrels| length + barrels),
        "objects": path_objects,
        "object_total": path_objects.len(),
        "stubs": stubs,
        "stub_total": stub_count,
        "stubs_omitted": stub_count - stubs.len().min(stub_count)
    });
    Ok((report, walked))
}

/// Truncate a path report's `objects` to [`MAX_PATH_OBJECTS`] for a command reply; its
/// `object_total` still counts them all. A report without an object list is left as it is.
pub(super) fn cap_path_objects(path: &mut Value) {
    if let Some(objects) = path.get_mut("objects").and_then(Value::as_array_mut) {
        objects.truncate(MAX_PATH_OBJECTS);
    }
}

/// The barrel height each path step adds, `Some(0)` for track and arc steps.
///
/// Consecutive barrel steps through one via form a run, measured from the layer
/// the path enters the via on: each step adds the run's stackup distance to its
/// exit layer less the distance already counted. A run therefore totals the
/// distance between its entry and exit layers, including the copper of inner
/// layers the via also contacts, whatever other copper touches it there. A step
/// is `None` once the run's distance is unknown.
fn step_barrels(topology: &Topology, edges: &[PathEdge], steps: &[(usize, usize)]) -> Vec<Option<i64>> {
    let mut run: Option<(Uuid, Uuid, Option<i64>)> = None;
    steps
        .iter()
        .map(|&(index, before)| {
            let (from, _, original) = edges[index];
            let edge = &topology.edges[original];
            if edge.kind != EdgeKind::ViaBarrel {
                run = None;
                return Some(0);
            }
            let lower = edge.barrel_to.unwrap_or(edge.layer);
            let (enter, exit) = if from == before { (edge.layer, lower) } else { (lower, edge.layer) };
            let (entry, counted) = match run {
                Some((via, entry, counted)) if via == edge.object => (entry, counted),
                _ => (enter, Some(0)),
            };
            let reached = topology.stackup.distance(entry, exit);
            run = Some((edge.object, entry, reached));
            reached.zip(counted).map(|(reached, counted)| reached - counted)
        })
        .collect()
}

/// Widen a via's span within one stub to cover a barrel edge from `upper` to
/// `lower`, keeping the outermost layers by copper position.
fn widen_span(spans: &mut BTreeMap<Uuid, (Uuid, Uuid)>, topology: &Topology, via: Uuid, upper: Uuid, lower: Uuid) {
    let position = |layer: Uuid| topology.stackup.copper_position(layer).unwrap_or(usize::MAX);
    let span = spans.entry(via).or_insert((upper, lower));
    if position(upper) < position(span.0) {
        span.0 = upper;
    }
    if position(lower) > position(span.1) {
        span.1 = lower;
    }
}

/// The board's layers with their names, in stackup order from the top; layers outside the
/// stackup keep board order after it.
fn stackup_layers(view: BoardView<'_>, topology: &Topology) -> Vec<(Uuid, String)> {
    let mut layers: Vec<(Uuid, String)> = view.layers().into_iter().map(|layer| (layer.id, layer.name)).collect();
    layers.sort_by_key(|(id, _)| topology.stackup.copper_position(*id).unwrap_or(usize::MAX));
    layers
}

/// The routed length of one matching-group member: a persistent net between its only two pads,
/// a signal path through series parts, or a differential pair's two sides combined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemberLength {
    /// The net's board name, when it has one; `None` for a signal path.
    pub name: Option<String>,
    /// `measured`, or why not: `not_connected`, `ambiguous`, `unsupported` or `unavailable`.
    pub status: &'static str,
    /// Why the length is missing, or facts that did not stop the measurement.
    pub reasons: Vec<String>,
    /// The two end pads as `{footprint, pad}` addresses; empty unless the net has exactly two.
    pub pads: Vec<Value>,
    /// Routed track and arc length between the pads; `None` unless measured.
    pub length_nm: Option<i64>,
    /// `length_nm` plus the crossed via barrels; `None` when a barrel distance is unknown.
    pub with_vias_nm: Option<i64>,
    /// Stubs leaving the measured path at interior junctions, over every segment.
    pub stubs: usize,
    /// Footprint IDs of the series parts a signal path crosses, in walking order; empty for a net.
    pub series_parts: Vec<String>,
    /// Tracks, arcs and vias on the measured path, over every segment; empty unless measured.
    pub objects: Vec<Uuid>,
    /// Whether `objects` lists the whole path. Measurements list every object, so this is
    /// `false` only when nothing was measured; callers still treat `false` as "cannot rule out".
    pub objects_complete: bool,
    /// Persistent nets the measured path runs on, in walking order: the member's own net, or
    /// each path segment's net that has a registered identity; empty unless measured.
    pub nets: Vec<Uuid>,
    /// A pair member's name, skew and per-side measurements; `None` for a net or a path.
    pub pair: Option<Value>,
    /// A signal path's nets in walking order, each with its own routed length; empty for a net,
    /// a pair, or a path whose series chain could not be chosen.
    pub segments: Vec<PathSegment>,
    /// Where on the board the measurement stops, one entry per unmeasured net with a known place
    /// (see [`fault`]); empty when measured.
    pub faults: Vec<Value>,
}

/// One net a signal path crosses, as `pcb.measure_signal_path` reports it in `segments`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathSegment {
    /// Position along the path from the `from` pad, starting at 0.
    pub index: usize,
    /// The net's board name, when it has one.
    pub net_name: Option<String>,
    /// The net's persistent identity, when it has a registered one.
    pub net: Option<Uuid>,
    /// The pad the path enters the net on, as `{footprint, pad}`.
    pub from: Value,
    /// The pad the path leaves the net by, as `{footprint, pad}`.
    pub to: Value,
    /// `measured`, or why not, as the segment report gives it.
    pub status: String,
    /// Routed track and arc length between the segment's two pads; `None` unless measured.
    pub length_nm: Option<i64>,
    /// Tracks, arcs and vias on the segment's measured route; empty unless measured.
    pub objects: Vec<Uuid>,
}

impl PathSegment {
    /// Read one entry of a signal-path report's `segments`; missing fields read as unknown.
    fn from_report(segment: &Value) -> Self {
        Self {
            index: segment["index"].as_u64().unwrap_or_default() as usize,
            net_name: segment["net"]["name"].as_str().map(str::to_owned),
            net: segment["net"]["target"]["net"].as_str().and_then(|net| net.parse().ok()),
            from: segment["from"].clone(),
            to: segment["to"].clone(),
            status: segment["status"].as_str().unwrap_or("unsupported").to_owned(),
            length_nm: segment["length_nm"].as_i64().filter(|_| segment["status"] == "measured"),
            objects: path_objects(segment),
        }
    }

    /// The report row of the segment, without its object list.
    pub(crate) fn to_json(&self) -> Value {
        json!({"index": self.index, "net_name": self.net_name, "net": self.net, "from": self.from, "to": self.to,
            "status": self.status, "length_nm": self.length_nm})
    }
}

impl MemberLength {
    /// A net that could not be measured, with its status and reasons.
    pub(crate) fn missing(name: Option<String>, status: &'static str, reasons: Vec<String>, pads: Vec<Value>) -> Self {
        Self {
            name,
            status,
            reasons,
            pads,
            length_nm: None,
            with_vias_nm: None,
            stubs: 0,
            series_parts: Vec::new(),
            objects: Vec::new(),
            objects_complete: false,
            nets: Vec::new(),
            pair: None,
            segments: Vec::new(),
            faults: Vec::new(),
        }
    }
}

/// Measure one persistent net of the board between its two pads, exactly as
/// `pcb.measure_routes` measures `path`.
///
/// Never fails: every refusal is a status with a reason. A net that is unknown, retired,
/// ambiguous, pending a board update or without board counterpart is `unavailable`. A net
/// with other than two pads is `unsupported`, because a whole-net total of a branched net is
/// not a length to match. The path statuses `not_connected`, `ambiguous` and `unsupported`
/// pass through with their reasons. Production callers measure through
/// [`measure_two_pad_net_in`] so the board copper is prepared once per request.
#[cfg(test)]
pub(crate) fn measure_two_pad_net(project: &Project, view: BoardView<'_>, net: Uuid) -> MemberLength {
    let copper = graph::BoardCopper::prepare(view);
    measure_two_pad_net_in(project, view, copper.as_ref(), &view.net_counterparts(), net)
}

/// Measure one member with the snapshot's shared copper geometry and net correspondence.
/// A preparation error reports each resolvable net as `unsupported` with that reason.
pub(crate) fn measure_two_pad_net_in(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&graph::BoardCopper<'_>, &CommandError>,
    counterparts: &NetCounterparts,
    net: Uuid,
) -> MemberLength {
    measure_two_pad_net_walk_in(project, view, copper, counterparts, net).0
}

/// [`measure_two_pad_net_in`] with the measured path's steps in walking order from the net's
/// first pad by name; the steps are empty unless the member is `measured`.
pub(crate) fn measure_two_pad_net_walk_in(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&graph::BoardCopper<'_>, &CommandError>,
    counterparts: &NetCounterparts,
    net: Uuid,
) -> (MemberLength, Vec<WalkedEdge>) {
    let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
    let (membership, persistent) = match resolve_net_membership_using(project, &target, |index| counterparts.schematic_to_board(index)) {
        Ok(resolved) => resolved,
        Err(error) => return (MemberLength::missing(None, "unavailable", vec![error.to_string()], Vec::new()), Vec::new()),
    };
    let name = view.net_membership_name(membership);
    let mut topology = match copper
        .map_err(CommandError::to_string)
        .and_then(|copper| graph::topology_in(copper, membership, persistent, ZoneCopper::TouchedFillOrOutline).map_err(|error| error.to_string()))
    {
        Ok(topology) => topology,
        Err(error) => return (MemberLength::missing(name, "unsupported", vec![error], Vec::new()), Vec::new()),
    };
    let pads = topology.pad_names();
    let [from, to] = pads.as_slice() else {
        let reason = format!("the net has {} pads; a net member is measured between exactly two pads", pads.len());
        return (MemberLength::missing(name, "unsupported", vec![reason], Vec::new()), Vec::new());
    };
    let (from, to) = (from.clone(), to.clone());
    let ends = vec![pad_value(&from), pad_value(&to)];
    let layers = stackup_layers(view, &topology);
    let (path, walked) = match path_walk(view, &mut topology, &from, &to, &layers) {
        Ok(walked) => walked,
        Err(error) => return (MemberLength::missing(name, "unsupported", vec![error.to_string()], ends), Vec::new()),
    };
    let reasons = strings(&path["reasons"]);
    let status = match path["status"].as_str() {
        Some("measured") => "measured",
        Some("not_connected") => "not_connected",
        Some("ambiguous") => "ambiguous",
        _ => "unsupported",
    };
    if status != "measured" {
        let faults = fault_of(&path).into_iter().collect();
        return (MemberLength { faults, ..MemberLength::missing(name, status, reasons, ends) }, Vec::new());
    }
    let member = MemberLength {
        name,
        status,
        reasons,
        pads: ends,
        length_nm: path["length_nm"].as_i64(),
        with_vias_nm: path["with_vias_nm"].as_i64(),
        stubs: path["stub_total"].as_u64().unwrap_or(0) as usize,
        series_parts: Vec::new(),
        objects: path_objects(&path),
        objects_complete: objects_complete(&path),
        nets: vec![net],
        pair: None,
        segments: Vec::new(),
        faults: Vec::new(),
    };
    (member, walked)
}

/// The place a path report gives for its missing measurement.
fn fault_of(path: &Value) -> Option<Value> {
    path.get("fault").filter(|fault| !fault.is_null()).cloned()
}

/// The object UUIDs a path report lists in `objects`.
fn path_objects(path: &Value) -> Vec<Uuid> {
    path["objects"].as_array().into_iter().flatten().filter_map(|object| object.as_str()?.parse().ok()).collect()
}

/// Whether a path report's `objects` lists every object it counts in `object_total`.
fn objects_complete(path: &Value) -> bool {
    path["objects"].as_array().map(|objects| objects.len() as u64) == path["object_total"].as_u64()
}

/// The string list in one report field.
fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|item| item.as_str().map(str::to_owned)).collect()
}

/// Measure one signal path between two `footprint:pad` geometry names, exactly as
/// `pcb.measure_signal_path` measures it without `through`: each net crossed between its pads,
/// plus the pad-centre span of each two-pad series part on the only chain between the end nets.
///
/// `copper` and `counterparts` are the snapshot's shared board inputs, as for
/// [`measure_two_pad_net_in`].
///
/// Never fails: an unplaced pad, a pad on no net, equal pads or a copper preparation error is
/// `unavailable` with the refusal as its reason, and the report's `not_connected`, `ambiguous`
/// and `unsupported` statuses pass through with their reasons.
pub(crate) fn measure_path_member(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&graph::BoardCopper<'_>, &CommandError>,
    counterparts: &NetCounterparts,
    from: &str,
    to: &str,
) -> MemberLength {
    let ends = vec![pad_value(from), pad_value(to)];
    let report = match signal_path::signal_path(project, view, copper, counterparts, from, to, None) {
        Ok(report) => report,
        Err(error) => return MemberLength::missing(None, "unavailable", vec![error.to_string()], ends),
    };
    let status = match report["status"].as_str() {
        Some("measured") => "measured",
        Some("not_connected") => "not_connected",
        Some("ambiguous") => "ambiguous",
        _ => "unsupported",
    };
    let series_parts: Vec<String> =
        report["series_parts"].as_array().into_iter().flatten().filter_map(|part| part["footprint"].as_str().map(str::to_owned)).collect();
    let segments: Vec<&Value> = report["segments"].as_array().into_iter().flatten().collect();
    let stubs = segments.iter().filter_map(|segment| segment["stub_total"].as_u64()).sum::<u64>() as usize;
    MemberLength {
        name: None,
        status,
        reasons: strings(&report["reasons"]),
        pads: ends,
        length_nm: report["length_nm"].as_i64(),
        with_vias_nm: report["with_vias_nm"].as_i64(),
        stubs,
        series_parts,
        objects: segments.iter().copied().flat_map(path_objects).collect(),
        objects_complete: !segments.is_empty() && segments.iter().copied().all(objects_complete),
        nets: if status == "measured" {
            segments.iter().filter_map(|segment| segment["net"]["target"]["net"].as_str()?.parse().ok()).collect()
        } else {
            Vec::new()
        },
        pair: None,
        segments: segments.iter().copied().map(PathSegment::from_report).collect(),
        faults: segments.iter().copied().filter_map(fault_of).collect(),
    }
}

/// How many pieces of the addressed net's routed copper the track or arc `object` forms, by
/// the same zone-free topology the measurement uses: `0` when it is not part of the net, `1`
/// when other copper joins it only at its ends, and more when a pad, via or track meets it
/// partway along, so that a path can walk only part of it. Fails as [`net_piece_counts`] does.
pub(crate) fn net_pieces(
    project: &Project,
    view: BoardView<'_>,
    copper: &graph::BoardCopper<'_>,
    target: &ClassTarget,
    object: Uuid,
) -> Result<usize, CommandError> {
    Ok(net_piece_counts(project, view, copper, target)?.get(&object).copied().unwrap_or(0))
}

/// The piece count ([`net_pieces`]) of every track, arc and via of the addressed net, from one
/// topology build, for a caller judging many objects of the net. Objects off the net are
/// absent. A net over the copper cap has no edges and is refused (`Unavailable`), since
/// membership cannot be decided; a target that does not resolve fails as
/// [`resolve_net_membership`] does. `copper` is the board's prepared copper, which a caller
/// asking about several nets prepares once.
pub(crate) fn net_piece_counts(
    project: &Project,
    view: BoardView<'_>,
    copper: &graph::BoardCopper<'_>,
    target: &ClassTarget,
) -> Result<BTreeMap<Uuid, usize>, CommandError> {
    let (membership, persistent) = resolve_net_membership(project, view, target)?;
    let topology = graph::topology_in(copper, membership, persistent, ZoneCopper::Ignore)?;
    if topology.capped {
        return Err(CommandError::Unavailable(topology.refusals().join("; ")));
    }
    let mut counts: BTreeMap<Uuid, usize> = BTreeMap::new();
    for edge in &topology.edges {
        *counts.entry(edge.object).or_default() += 1;
    }
    Ok(counts)
}

/// The net a `pcb.measure_routes` call that names only `pair` measures: the pair's positive net
/// when it resolves on `view`, otherwise its negative net when that one does, so a retired or
/// unresolvable side does not withhold the pair section and the other side's status. When
/// neither side resolves the positive net is returned and its resolver error stands.
fn pair_default_target(project: &Project, view: BoardView<'_>, pair: &crate::nets::Pair) -> ClassTarget {
    let side = |net| ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
    let (positive, negative) = (side(pair.positive), side(pair.negative));
    if resolve_net_membership(project, view, &positive).is_err() && resolve_net_membership(project, view, &negative).is_ok() {
        negative
    } else {
        positive
    }
}

/// A geometry pad name `footprint:pad` as a `{footprint, pad}` address.
fn pad_value(name: &str) -> Value {
    let (footprint, pad) = name.split_once(':').unwrap_or((name, ""));
    json!({"footprint": footprint, "pad": pad})
}

impl Session {
    /// Measure one addressed net's routed length without changing revision,
    /// history or saved bytes.
    ///
    /// `target` is one scoped net target of the explicit or only board. With
    /// `from` and `to` pads — both or neither — the report adds the routed path
    /// between them; a pad off the net is a `NotFound` error and a lone `from` or
    /// `to` is refused. The path lists at most [`MAX_PATH_OBJECTS`] objects, with
    /// `object_total` counting all of them. With `pair` the report adds the pair's bend skew,
    /// and `target` may be omitted; see [`measure_routes`]. The result remains available when
    /// MCP suppresses ordinary project inspection.
    pub(crate) fn measure_routes_query(&self, params: &Value) -> Result<Value, CommandError> {
        let mut report = measure_routes(self.open_project()?, params)?;
        cap_path_objects(&mut report["path"]);
        Ok(json!({"revision": self.revision(), "route_length": report}))
    }
}

/// The `route_length` report of [`Session::measure_routes_query`] for one project snapshot,
/// so a background job can measure the snapshot it captured; errors are the same. Unlike the
/// reply, the path lists every object it crosses.
///
/// With `pair`, the UUID of a saved differential pair, the report adds a `pair` section with the
/// skew the pair's bends add ([`pair_bends::pair_report`]), and `target` may be omitted: it then
/// addresses the pair's positive net, or its negative net when only that one resolves
/// ([`pair_default_target`]). An unknown pair is a `NotFound` error, and a request with neither
/// `target` nor `pair` is refused.
pub(crate) fn measure_routes(project: &Project, params: &Value) -> Result<Value, CommandError> {
    let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
    let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pair = match params.get("pair").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => {
            let id: Uuid = value
                .as_str()
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| CommandError::InvalidParams("pair must be the UUID of a saved differential pair.".into()))?;
            let pair = crate::board::matching_groups::find_pair(&project.net_registry, id)
                .ok_or_else(|| CommandError::NotFound(format!("No differential pair {id} is saved in this project.")))?;
            Some(pair)
        }
    };
    let target_value = match (params.get("target"), pair) {
        (Some(target), _) => target.clone(),
        (None, Some(pair)) => {
            serde_json::to_value(pair_default_target(project, view, pair)).map_err(|error| CommandError::Unavailable(error.to_string()))?
        }
        (None, None) => return Err(CommandError::InvalidParams("A scoped net target or a differential pair is required.".into())),
    };
    let target = ClassTarget::parse(&target_value)?;
    let ends = match (params.get("from"), params.get("to")) {
        (None, None) => None,
        (Some(_), Some(_)) => Some((pad_name(params, "from")?, pad_name(params, "to")?)),
        _ => return Err(CommandError::InvalidParams("Give both a from pad and a to pad, or neither.".into())),
    };
    let (membership, persistent) = resolve_net_membership(project, view, &target)?;
    let name = view.net_membership_name(membership);
    let mut topology = graph::topology(view, membership, persistent, ZoneCopper::TouchedFillOrOutline)?;
    let layers = stackup_layers(view, &topology);
    let net = net_report(&topology, &layers);
    let path = match &ends {
        Some((from, to)) => {
            let mut path = path_report(view, &mut topology, from, to, &layers)?;
            path["from"] = params["from"].clone();
            path["to"] = params["to"].clone();
            path
        }
        None => Value::Null,
    };
    let mut report = json!({
        "version": REPORT_VERSION,
        "board": board,
        "net": {"target": target_value, "name": name},
        "totals": net,
        "path": path,
        "conventions": conventions()
    });
    if let Some(pair) = pair {
        report["pair"] = pair_bends::pair_report(project, view, pair);
        report["conventions"]["pair_bends"] = json!(
            "each side is measured between its net's two pads; a bend's skew is the outer conductor's length through it minus the inner one's, signed positive minus negative; a corner is measured between the cross-sections through the inner corner, an arc by its swept length; bends that run beside no bend of the other conductor are uncoupled and their skew is in other_skew_nm"
        );
    }
    Ok(report)
}

mod pair_bends;
pub(crate) mod signal_path;

pub use signal_path::MEASURE_SIGNAL_PATH;

#[cfg(test)]
mod tests;
