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
fn edge(source: &Contour, radius: f64, a: &Contour, b: &Contour, clearance: i64) -> Option<bool> {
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
    Some(parity)
}

fn barrier<'a>(pad: &CheckedPad, source: &Contour, neighbors: &[&Land<'a>], steps: &mut usize) -> Result<Option<Barrier<'a>>, CommandError> {
    let radius = pad.width_nm as f64 / 2.;
    // A consistent assignment of ray-crossing parity to each reachable vertex exists
    // exactly when all cycles in the component cross the ray an even number of times.
    let mut parity = vec![None; neighbors.len()];
    let mut stack = Vec::new();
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
                let gap = a.shape.gap(b.shape);
                if gap >= (pad.width_nm + 2 * clearance) as f64 {
                    continue;
                }
                let Some(crossing) = edge(source, radius, a.shape, b.shape, clearance) else { continue };
                let next = odd ^ crossing;
                match parity[j] {
                    None => {
                        parity[j] = Some(next);
                        stack.push((j, next));
                    }
                    Some(previous) if previous != next => {
                        return Ok(Some(Barrier {
                            left: &a.pad.object_id,
                            right: &b.pad.object_id,
                            measured: gap.floor() as i64,
                            clearance,
                            layer: a.layer,
                        }));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(None)
}

pub(super) fn check(pads: &[CheckedPad], findings: &mut Vec<Finding>) -> Result<(), CommandError> {
    let lands: Vec<_> = pads.iter().flat_map(|pad| pad.lands.iter().map(move |(layer, shape)| Land { pad, layer: *layer, shape })).collect();
    let index = PairIndex::new(lands.iter().map(|land| land.shape));
    let max_clearance = pads.iter().map(|pad| pad.clearance_nm).max().unwrap_or_default();
    let mut search = Search::default();
    let mut steps = MAX_STEPS;
    let mut neighbors = Vec::new();
    'pads: for pad in pads.iter().filter(|pad| pad.membership.is_some()) {
        let mut witness = None;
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
            if witness.is_none() {
                continue 'pads;
            }
        }
        if let Some(Barrier { left, right, measured, clearance, layer }) = witness {
            let required = pad.width_nm + 2 * clearance;
            findings.push(Finding {
                rule_id: "pad.unreachable".into(),
                severity: Severity::Error,
                object_ids: vec![pad.object_id.clone(), left.into(), right.into()],
                net: pad.net.clone(),
                measured_nm: Some(measured),
                required_nm: Some(required),
                width_nm: Some(pad.width_nm),
                clearance_nm: Some(clearance),
                message: format!(
                    "Foreign pads enclose every occupied layer. On {layer}, {left} to {right} leaves {measured} nm; at least {required} nm needed."
                ),
            });
        }
    }
    Ok(())
}
