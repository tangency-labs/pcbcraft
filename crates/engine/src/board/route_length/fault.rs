//! Where on the board a route measurement stops, so an editor can mark the spot and a finding can
//! point at it. A fault is one JSON object:
//!
//! - `kind`: `gap` (no copper joins the pads), `parallel` (extra copper joins two points of the
//!   path) or `zone` (a same-net pour touches the route).
//! - `points`: positions in board nanometres. For a gap, the two nearest copper ends, one from each
//!   pad's side; for parallel copper, the points where it meets the path.
//! - `pads`: `{footprint, pad}` addresses of the pads involved: one at a gap with no copper on it,
//!   or one the pour touches.
//! - `objects`: the tracks, arcs and vias involved: the extra copper, or what the pour touches.
use super::{MAX_PATH_OBJECTS, PathEdge, Topology, pad_value};
use crate::{
    board::{matching_groups::findings::pad_centers, view::BoardView},
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Positions of each compact node that has any, from the copper ends joined at it.
fn node_points(topology: &mut Topology, edges: &[PathEdge]) -> BTreeMap<usize, Vec<Point>> {
    let junctions = topology.junction_points();
    let mut points: BTreeMap<usize, Vec<Point>> = BTreeMap::new();
    for &(from, to, original) in edges {
        let Some((raw_from, raw_to)) = topology.edges.get(original).map(|edge| (edge.from, edge.to)) else { continue };
        for (node, raw) in [(from, raw_from), (to, raw_to)] {
            if !points.contains_key(&node) {
                let at = junctions.get(&topology.junction(raw)).map(|at| at.iter().map(|(_, point)| *point).collect()).unwrap_or_default();
                points.insert(node, at);
            }
        }
    }
    points
}

/// The gap between the copper of two pads that no route joins: the nearest pair of copper ends,
/// whichever layers they are on, so a missing via shows as one place. A pad without copper
/// counts as its centre and is listed in `pads`. `ends` names each pad with its compact node.
pub(super) fn gap(
    view: BoardView<'_>,
    topology: &mut Topology,
    edges: &[PathEdge],
    adjacency: &[Vec<(usize, usize)>],
    ends: [(usize, &str); 2],
) -> Value {
    let points = node_points(topology, edges);
    let side = |start: usize| {
        let (mut seen, mut stack, mut found) = (BTreeSet::from([start]), vec![start], Vec::new());
        while let Some(node) = stack.pop() {
            found.extend(points.get(&node).into_iter().flatten().copied());
            for &(next, _) in adjacency.get(node).into_iter().flatten() {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        found
    };
    let mut sides = ends.map(|(node, _)| side(node));
    let bare: Vec<&str> = ends.iter().zip(&sides).filter(|(_, side)| side.is_empty()).map(|((_, pad), _)| *pad).collect();
    if !bare.is_empty() {
        let centers = pad_centers(view, &bare.iter().map(|pad| (*pad).to_owned()).collect());
        for ((_, pad), side) in ends.iter().zip(&mut sides) {
            if side.is_empty() {
                side.extend(centers.get(*pad).copied());
            }
        }
    }
    let [near, far] = sides;
    let at: Vec<Point> = nearest(&near, far).map_or_else(Vec::new, |(a, b)| vec![a, b]);
    json!({"kind": "gap", "points": at, "pads": bare.iter().copied().map(pad_value).collect::<Vec<_>>(), "objects": []})
}

/// The closest pair with one point from each list; `None` when a list is empty. The second list
/// is searched outward by X, so far points are not compared.
fn nearest(near: &[Point], mut far: Vec<Point>) -> Option<(Point, Point)> {
    far.sort_unstable_by_key(|point| (point.x_nm, point.y_nm));
    let mut best: Option<(i128, Point, Point)> = None;
    for &a in near {
        let split = far.partition_point(|b| b.x_nm < a.x_nm);
        let mut look = |b: Point| {
            let (dx, dy) = (i128::from(a.x_nm) - i128::from(b.x_nm), i128::from(a.y_nm) - i128::from(b.y_nm));
            if best.is_some_and(|(least, _, _)| dx * dx >= least) {
                return false;
            }
            let distance = dx * dx + dy * dy;
            if best.is_none_or(|(least, _, _)| distance < least) {
                best = Some((distance, a, b));
            }
            true
        };
        for &b in far.iter().skip(split) {
            if !look(b) {
                break;
            }
        }
        for &b in far.iter().take(split).rev() {
            if !look(b) {
                break;
            }
        }
    }
    best.map(|(_, a, b)| (a, b))
}

/// Copper beside the path: `objects` is the extra copper, which meets the path at the compact
/// nodes `meets`.
pub(super) fn parallel(topology: &mut Topology, edges: &[PathEdge], meets: &BTreeSet<usize>, objects: &[Uuid]) -> Value {
    let points = node_points(topology, edges);
    let at: Vec<Point> = meets.iter().filter_map(|node| points.get(node)?.first().copied()).collect();
    json!({"kind": "parallel", "points": at, "pads": [], "objects": objects.iter().take(MAX_PATH_OBJECTS).collect::<Vec<_>>()})
}

/// The items among `names` (pads and object IDs of the route) that a same-net pour touches.
pub(super) fn zone<'a>(touched: &BTreeSet<String>, names: impl IntoIterator<Item = &'a String>) -> Value {
    let names: BTreeSet<&String> = names.into_iter().filter(|name| touched.contains(*name)).collect();
    let (pads, objects): (Vec<&String>, Vec<&String>) = names.into_iter().partition(|name| name.contains(':'));
    json!({
        "kind": "zone",
        "points": [],
        "pads": pads.into_iter().map(|name| pad_value(name)).collect::<Vec<_>>(),
        "objects": objects.into_iter().take(MAX_PATH_OBJECTS).collect::<Vec<_>>()
    })
}
