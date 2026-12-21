//! Prove a local enclosure rather than extrapolating from one narrow gap. A closed walk
//! through forbidden trace-centre positions, winding oddly around the land, separates it
//! from the outside. Missing a walk is not a guarantee of routability.
use super::{CheckedPad, CommandError, Contour, Finding, Point, Severity, Uuid};
use crate::board::pair_index::{Bounds, Hit, PairIndex, Search};
use crate::net_classes::pair_clearance;

const MAX_STEPS: usize = 2_000_000;
const MAX_NEIGHBORS: usize = 64;

fn exhausted() -> CommandError {
    CommandError::Unavailable("pre-route enclosure search exceeded its work limit".into())
}

struct Land<'a> {
    pad: &'a CheckedPad,
    layer: Uuid,
    shape: &'a Contour,
}

struct Barrier<'a> {
    left: &'a str,
    right: &'a str,
    measured: i64,
    clearance: i64,
    layer: Uuid,
    bounds: [i64; 4],
}

/// A via inside the walk needs a legal centre inside its bounding box. Prove exclusion
/// only when every tile lies strictly inside a foreign land's expanded anchor disk.
/// Failure to cover a tile says nothing about whether a via can actually be placed.
fn excludes_vias(pad: &CheckedPad, neighbors: &[&Land<'_>], [x0, y0, x1, y1]: [i64; 4]) -> bool {
    // Fan eight triangles out from the centre. A disk containing all three vertices
    // covers the whole triangle, including the boundary shared with the next tile.
    let (cx, cy) = (x0.midpoint(x1), y0.midpoint(y1));
    let rim = [(x0, y0), (cx, y0), (x1, y0), (x1, cy), (x1, y1), (cx, y1), (x0, y1), (x0, cy), (x0, y0)];
    rim.windows(2).all(|side| {
        neighbors.iter().any(|other| {
            let anchor = other.shape.core[0];
            let clearance = pair_clearance(pad.clearance_nm, other.pad.clearance_nm);
            let radius = other.shape.radius + pad.min_via_nm as f64 / 2. + clearance as f64;
            [(cx, cy), side[0], side[1]].into_iter().all(|(x, y)| ((x - anchor.x_nm) as f64).hypot((y - anchor.y_nm) as f64) < radius)
        })
    })
}

/// Half-open ray crossing: a shared vertex counts on only one side of the ray.
fn crosses(origin: Point, a: Point, b: Point) -> bool {
    let relative = |p: Point| (i128::from(p.x_nm - origin.x_nm), i128::from(p.y_nm - origin.y_nm));
    let (ax, ay) = relative(a);
    let (bx, by) = relative(b);
    (ay > 0) != (by > 0) && ((ax * by > bx * ay) == (by > ay))
}

/// For convex obstacles a common point strictly inside both expanded lands can be
/// joined to their core vertices entirely within forbidden space. Recheck the rounded
/// midpoint, and reject edges crossing *any* possible track contact with the source.
fn edge(source: &Contour, radius: f64, a: &Contour, b: &Contour, clearance: i64) -> Option<(bool, Point)> {
    let middle = a.gap_midpoint(b);
    let point = Contour::capsule(middle, middle, 0.);
    let mut parity = false;
    for obstacle in [a, b] {
        let anchor = obstacle.core[0];
        if obstacle.gap(&point) >= radius + clearance as f64 || source.overlaps_segment(anchor, middle, radius) {
            return None;
        }
        parity ^= crosses(source.core[0], anchor, middle);
    }
    Some((parity, middle))
}

#[derive(Clone, Copy)]
struct TreeEdge {
    parent: usize,
    middle: Point,
    depth: usize,
}

/// Follow the two tree paths only as far as their common ancestor. The shared path
/// above it is not part of the cycle closed by the conflicting edge.
fn cycle_bounds(neighbors: &[&Land<'_>], tree: &[TreeEdge], mut i: usize, mut j: usize, middle: Point) -> Option<[i64; 4]> {
    let mut bounds = [middle.x_nm, middle.y_nm, middle.x_nm, middle.y_nm];
    let mut include = |point: Point| {
        bounds[0] = bounds[0].min(point.x_nm);
        bounds[1] = bounds[1].min(point.y_nm);
        bounds[2] = bounds[2].max(point.x_nm);
        bounds[3] = bounds[3].max(point.y_nm);
    };
    while i != j {
        if tree[i].depth < tree[j].depth {
            std::mem::swap(&mut i, &mut j);
        }
        if tree[i].depth == 0 {
            // Distinct roots have no common ancestor and cannot close a cycle.
            return None;
        }
        include(neighbors[i].shape.core[0]);
        include(tree[i].middle);
        i = tree[i].parent;
    }
    include(neighbors[i].shape.core[0]);
    Some(bounds)
}

/// Look for a cycle of neighboring lands that encloses the source pad.
/// Each ordered pair of distinct neighbors examined consumes one shared search
/// step. Return `CommandError::Unavailable` if no step remains for the next pair.
fn barrier<'a>(pad: &CheckedPad, source: &Contour, neighbors: &[&Land<'a>], steps: &mut usize) -> Result<Option<Barrier<'a>>, CommandError> {
    let radius = pad.width_nm as f64 / 2.;
    // A consistent assignment of ray-crossing parity to each reachable vertex exists
    // exactly when all cycles in the component cross the ray an even number of times.
    let mut parity = vec![None; neighbors.len()];
    let mut stack = Vec::new();
    let mut tree = vec![TreeEdge { parent: 0, middle: source.core[0], depth: 0 }; neighbors.len()];
    for root in 0..neighbors.len() {
        if parity[root].is_some() {
            continue;
        }
        parity[root] = Some(false);
        stack.push((root, false));
        while let Some((i, odd)) = stack.pop() {
            let a = neighbors[i];
            for (j, b) in neighbors.iter().enumerate() {
                if i == j {
                    continue;
                }
                *steps = steps.checked_sub(1).ok_or_else(exhausted)?;
                // The smaller clearance gives a conservative symmetric proof even for unlike classes.
                let clearance = pair_clearance(pad.clearance_nm, a.pad.clearance_nm.min(b.pad.clearance_nm));
                // Parallel segments can have several equally close points. Use the same
                // witness for both traversals of this undirected edge.
                let (first, second) = if i < j { (a.shape, b.shape) } else { (b.shape, a.shape) };
                let gap = first.gap(second);
                if gap >= (pad.width_nm + 2 * clearance) as f64 {
                    continue;
                }
                let Some((crossing, middle)) = edge(source, radius, first, second, clearance) else { continue };
                let next = odd ^ crossing;
                match parity[j] {
                    None => {
                        parity[j] = Some(next);
                        tree[j] = TreeEdge { parent: i, middle, depth: tree[i].depth + 1 };
                        stack.push((j, next));
                    }
                    Some(previous) if previous != next => {
                        let Some(bounds) = cycle_bounds(neighbors, &tree, i, j, middle) else { continue };
                        return Ok(Some(Barrier {
                            left: &a.pad.object_id,
                            right: &b.pad.object_id,
                            measured: gap.floor() as i64,
                            clearance,
                            layer: a.layer,
                            bounds,
                        }));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(None)
}

pub(super) fn check(pads: &[CheckedPad], copper_layers: usize, findings: &mut Vec<Finding>) -> Result<(), CommandError> {
    let lands: Vec<_> = pads.iter().flat_map(|pad| pad.lands.iter().map(move |(layer, shape)| Land { pad, layer: *layer, shape })).collect();
    let index = PairIndex::new(lands.iter().map(|land| land.shape));
    let max_clearance = pads.iter().map(|pad| pad.clearance_nm).max().unwrap_or_default();
    let mut search = Search::default();
    let mut steps = MAX_STEPS;
    let mut neighbors = Vec::new();
    'pads: for pad in pads.iter().filter(|pad| pad.membership.is_some()) {
        let mut witness = None;
        let mut possible_escape = false;
        for (layer, source) in &pad.lands {
            if source.rounded_core().is_none() {
                continue 'pads;
            }
            neighbors.clear();
            let bounds = Bounds::from_contour(source);
            index.begin(&mut search, 2. * (pad.width_nm + 2 * max_clearance) as f64);
            loop {
                steps = steps.checked_sub(1).ok_or_else(exhausted)?;
                match index.next_for(bounds, &mut search) {
                    Hit::Pending => continue,
                    Hit::Done => break,
                    Hit::Candidate(i) => {
                        let other = &lands[i];
                        if other.layer == *layer && pad.membership != other.pad.membership && other.shape.rounded_core().is_some() {
                            if neighbors.len() == MAX_NEIGHBORS {
                                return Err(exhausted());
                            }
                            neighbors.push(other);
                        }
                    }
                }
            }
            witness = barrier(pad, source, &neighbors, &mut steps)?;
            let Some(closed) = &witness else { continue 'pads };
            if copper_layers > 1 && !possible_escape && !excludes_vias(pad, &neighbors, closed.bounds) {
                possible_escape = true;
            }
        }
        if let Some(Barrier { left, right, measured, clearance, layer, .. }) = witness {
            let (rule, severity, note) = if possible_escape {
                ("pad.layer_enclosed", Severity::Warning, " Check for a via escape inside the barrier.")
            } else {
                ("pad.unreachable", Severity::Error, "")
            };
            let required = pad.width_nm + 2 * clearance;
            findings.push(Finding {
                rule_id: rule.into(),
                severity,
                object_ids: vec![pad.object_id.clone(), left.into(), right.into()],
                net: pad.net.clone(),
                measured_nm: Some(measured),
                required_nm: Some(required),
                width_nm: Some(pad.width_nm),
                clearance_nm: Some(clearance),
                message: format!(
                    "Foreign pads enclose every occupied layer. On {layer}, {left} to {right} leaves {measured} nm; at least {required} nm needed.{note}"
                ),
            });
        }
    }
    Ok(())
}
