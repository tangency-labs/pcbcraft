//! Force vectors: where each placed footprint would make its connections shortest.
//!
//! For a placed footprint F, every airwire the accepted ratsnest draws with exactly one end on F
//! joins one of F's pads `p` to a pad `q` of another part. Moving F by `d`, with its rotation and
//! side unchanged and every other part fixed, gives those airwires the total straight length
//! `f(d) = Σ |p + d − q|`. The vector this module reports minimises `f`: it is the geometric
//! median of the offsets `q − p`. Airwires between two pads of F keep their length under any
//! translation and are ignored.
//!
//! The spanning trees are held at the ratsnest drawn now. After the move the ratsnest is rebuilt
//! and may choose other airwires. When the moved pads' copper islands are unchanged, each net's
//! new minimum spanning tree is never longer than the old tree measured at the new position, so
//! moving the footprint to `target` then shortens the board's total airwire length by at least
//! `airwire_length_nm` minus `airwire_length_at_target_nm`.
//!
//! The result is advice only: it ignores courtyards, keep-outs and other parts, so a target may
//! lie on another part, and nothing here moves a footprint or edits the board.

use super::{placement_report::airwire_length_nm, ratsnest::Ratsnest, view::BoardView};
use crate::schematic::Point;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const PLACEMENT_FORCES: &str = "pcb.placement_forces";

/// Format version of the `placement_forces` object.
pub const REPORT_VERSION: u32 = 1;

/// Vectors shorter than this are reported as zero: the footprint already sits at, or within this
/// distance of, a position where its airwires are shortest.
pub const MIN_VECTOR_NM: i64 = 1_000;

/// A span of offsets of i64 coordinates is below 2^65 nm. Eighty halvings resolve it
/// to less than 0.001 nm unless the endpoints already round to adjacent floats.
const BISECTIONS: usize = 80;

/// Allow for rounding in the unit pulls, not a geometric tolerance: a nearly balanced
/// anchor can still be far from the minimum on a shallow slope.
const OPTIMALITY_SLACK: f64 = 16. * f64::EPSILON;

type WeightedPoint = ((f64, f64), f64);

/// A translation in nanometres.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Vector {
    pub dx_nm: i64,
    pub dy_nm: i64,
}

/// The force vector of one placed footprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlacementForce {
    /// Canonical placement ID, `footprint-N`.
    pub footprint: String,
    pub reference: Option<String>,
    /// The footprint origin now.
    pub position: Point,
    /// The footprint origin after the suggested move: `position` plus `vector`.
    pub target: Point,
    /// The suggested move, zero when the footprint already sits where its airwires are shortest.
    pub vector: Vector,
    /// Length of `vector`, rounded to the nearest nanometre.
    pub length_nm: i64,
    /// Airwires with exactly one end on this footprint.
    pub airwires: usize,
    /// Their total straight length now, each length rounded to the nearest nanometre.
    pub airwire_length_nm: i64,
    /// Their total straight length with the footprint at `target`, rounded the same way.
    pub airwire_length_at_target_nm: i64,
}

/// For each placed footprint, the airwires with exactly one end on it, as (its pad, the other
/// end). Airwires between two pads of one footprint are left out.
fn incident(ratsnest: &Ratsnest) -> BTreeMap<u64, Vec<(Point, Point)>> {
    let mut by_footprint = BTreeMap::<u64, Vec<(Point, Point)>>::new();
    for line in &ratsnest.lines {
        let (from, to) = (line.from.pad.footprint, line.to.pad.footprint);
        if from == to {
            continue;
        }
        by_footprint.entry(from).or_default().push((line.from.position, line.to.position));
        by_footprint.entry(to).or_default().push((line.to.position, line.from.position));
    }
    by_footprint
}

/// The offsets `q − p` of `pairs`, exact in `i128`, with how many airwires share each offset.
fn anchors(pairs: &[(Point, Point)]) -> BTreeMap<(i128, i128), u32> {
    let mut anchors = BTreeMap::<(i128, i128), u32>::new();
    for (pad, other) in pairs {
        let offset = (i128::from(other.x_nm) - i128::from(pad.x_nm), i128::from(other.y_nm) - i128::from(pad.y_nm));
        *anchors.entry(offset).or_default() += 1;
    }
    anchors
}

/// A translation `d` minimising `Σ w·|d − a|` over the weighted `anchors`.
///
/// An anchor is a minimum when the weighted pull of the other anchors towards them is no
/// stronger than its own weight. When several anchors are minima the anchors are collinear and
/// every point between the outermost two is a minimum; the one nearest the current position (the
/// zero translation) is returned, so a footprint already on that segment gets a zero vector.
/// Otherwise the minimum is unique and lies off the anchors. Bisect the convex function
/// g(x) = min_y f(x,y). At the best y the vertical pull vanishes, so the horizontal pull
/// tells which side contains the minimum even when the slope is very shallow. No anchors
/// give the zero translation.
fn optimal_offset(anchors: &BTreeMap<(i128, i128), u32>) -> (f64, f64) {
    let points: Vec<WeightedPoint> = anchors.iter().map(|(&(x, y), &weight)| ((x as f64, y as f64), f64::from(weight))).collect();
    match points.as_slice() {
        [] => return (0., 0.),
        [(only, _)] => return *only,
        _ => {}
    }
    let total: f64 = points.iter().map(|(_, weight)| weight).sum();
    let minima: Vec<(f64, f64)> = points
        .iter()
        .enumerate()
        .filter(|&(index, &(anchor, weight))| {
            let (mut pull_x, mut pull_y) = (0_f64, 0_f64);
            for (other, &(point, other_weight)) in points.iter().enumerate() {
                if other == index {
                    continue;
                }
                let (dx, dy) = (point.0 - anchor.0, point.1 - anchor.1);
                // Distinct integer anchors are at least 1 nm apart.
                let distance = dx.hypot(dy);
                pull_x += other_weight * dx / distance;
                pull_y += other_weight * dy / distance;
            }
            f64::hypot(pull_x, pull_y) <= weight + total * OPTIMALITY_SLACK
        })
        .map(|(_, &(anchor, _))| anchor)
        .collect();
    if let Some(&first) = minima.first() {
        let farthest = |from: (f64, f64)| {
            minima.iter().copied().fold(from, |best, point| {
                if (point.0 - from.0).hypot(point.1 - from.1) > (best.0 - from.0).hypot(best.1 - from.1) { point } else { best }
            })
        };
        let start = farthest(first);
        let end = farthest(start);
        return nearest_to_origin(start, end);
    }

    let (mut left, mut right) = (f64::MAX, f64::MIN);
    let (mut bottom, mut top) = (f64::MAX, f64::MIN);
    for &((x, y), _) in &points {
        left = left.min(x);
        right = right.max(x);
        bottom = bottom.min(y);
        top = top.max(y);
    }
    for _ in 0..BISECTIONS {
        let x = left.midpoint(right);
        let (y, pull) = vertical_minimum(&points, x, bottom, top);
        if pull == 0. || x == left || x == right {
            return (x, y);
        }
        if pull > 0. {
            left = x;
        } else {
            right = x;
        }
    }
    let x = left.midpoint(right);
    (x, vertical_minimum(&points, x, bottom, top).0)
}

/// Minimise along a vertical line and return (y, horizontal pull). At an anchor its
/// weight can cancel a vertical pull of up to that weight with zero horizontal component.
fn vertical_minimum(points: &[WeightedPoint], x: f64, mut bottom: f64, mut top: f64) -> (f64, f64) {
    let mut remaining = BISECTIONS;
    loop {
        let y = bottom.midpoint(top);
        let (mut horizontal, mut vertical, mut here) = (0., 0., 0.);
        for &((ax, ay), weight) in points {
            let (dx, dy) = (ax - x, ay - y);
            // Squared differences of i64-derived offsets fit comfortably in f64.
            let distance = (dx * dx + dy * dy).sqrt();
            if distance == 0. {
                here += weight;
            } else {
                horizontal += weight * dx / distance;
                vertical += weight * dy / distance;
            }
        }
        if vertical.abs() <= here || y == bottom || y == top || remaining == 0 {
            return (y, horizontal);
        }
        remaining -= 1;
        if vertical > 0. {
            bottom = y;
        } else {
            top = y;
        }
    }
}

/// The point of the segment `start`–`end` nearest the origin.
fn nearest_to_origin(start: (f64, f64), end: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length_sq = dx * dx + dy * dy;
    if length_sq == 0. {
        return start;
    }
    let along = (-(start.0 * dx + start.1 * dy) / length_sq).clamp(0., 1.);
    (start.0 + along * dx, start.1 + along * dy)
}

/// Total rounded straight length of `pairs` with the first end of each moved by `vector`.
fn total_length(pairs: &[(Point, Point)], vector: Vector) -> i64 {
    pairs
        .iter()
        .map(|&(pad, other)| {
            let moved = Point { x_nm: pad.x_nm.saturating_add(vector.dx_nm), y_nm: pad.y_nm.saturating_add(vector.dy_nm) };
            airwire_length_nm(moved, other)
        })
        .sum()
}

impl BoardView<'_> {
    /// The force vector of each placed footprint with at least one airwire to another part in
    /// `ratsnest`, which must be this board's [`BoardView::ratsnest`]. `footprints` keeps only
    /// those placements; their airwires still count whatever the other end. Rows are ordered by
    /// vector length, longest first, then by footprint ID, so the same placement always gives
    /// the same list.
    ///
    /// The vector is rounded to whole nanometres. It is zero when it would be shorter than
    /// [`MIN_VECTOR_NM`] or would not make the rounded total shorter, so a non-zero vector always
    /// shortens the footprint's airwires. Footprints without such airwires are left out. Nothing
    /// is edited.
    pub fn placement_forces(self, ratsnest: &Ratsnest, footprints: Option<&BTreeSet<u64>>) -> Vec<PlacementForce> {
        let project = self.project();
        let mut rows: Vec<(u64, PlacementForce)> = Vec::new();
        for (id, pairs) in incident(ratsnest) {
            if footprints.is_some_and(|set| !set.contains(&id)) {
                continue;
            }
            let Some(placement) = project.board.placement(id) else { continue };
            let position = Point { x_nm: placement.x_nm, y_nm: placement.y_nm };
            let (dx, dy) = optimal_offset(&anchors(&pairs));
            let mut vector = Vector { dx_nm: dx.round() as i64, dy_nm: dy.round() as i64 };
            let now = total_length(&pairs, Vector::default());
            let mut at_target = total_length(&pairs, vector);
            if (vector.dx_nm as f64).hypot(vector.dy_nm as f64) < MIN_VECTOR_NM as f64 || at_target >= now {
                vector = Vector::default();
                at_target = now;
            }
            let target = Point { x_nm: position.x_nm.saturating_add(vector.dx_nm), y_nm: position.y_nm.saturating_add(vector.dy_nm) };
            rows.push((
                id,
                PlacementForce {
                    footprint: format!("footprint-{id}"),
                    reference: placement.reference_on(project).map(str::to_owned),
                    position,
                    target,
                    vector,
                    length_nm: (vector.dx_nm as f64).hypot(vector.dy_nm as f64).round() as i64,
                    airwires: pairs.len(),
                    airwire_length_nm: now,
                    airwire_length_at_target_nm: at_target,
                },
            ));
        }
        rows.sort_by(|a, b| b.1.length_nm.cmp(&a.1.length_nm).then(a.0.cmp(&b.0)));
        rows.into_iter().map(|(_, row)| row).collect()
    }
}

impl crate::Session {
    /// Answer `pcb.placement_forces` without changing revision, history or saved bytes. An
    /// omitted `limit` lists [`super::placement_report::DEFAULT_LIMIT`] rows. A `footprints`
    /// entry that names no placement on the board is `not_found`; a board without accepted
    /// connectivity is `unavailable`.
    pub(crate) fn placement_forces_query(&self, params: &Value) -> Result<Value, crate::CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| crate::CommandError::Unavailable("Board unavailable.".into()))?;
        let limit = params.get("limit").and_then(Value::as_u64).map_or(super::placement_report::DEFAULT_LIMIT, |limit| limit as usize);
        let footprints = super::placement_report::footprint_filter(view, params)?;
        let ratsnest = view.ratsnest().map_err(crate::CommandError::Unavailable)?;
        let mut rows = view.placement_forces(&ratsnest, footprints.as_ref());
        let omitted = rows.len().saturating_sub(limit);
        rows.truncate(limit);
        let rows = serde_json::to_value(&rows).map_err(|error| crate::CommandError::Unavailable(error.to_string()))?;
        Ok(json!({
            "revision": self.revision(),
            "placement_forces": {
                "version": REPORT_VERSION,
                "board": board.board,
                "limit": limit,
                "footprint_filter": params.get("footprints").cloned().unwrap_or(Value::Null),
                "footprints": {"rows": rows, "omitted": omitted},
            },
        }))
    }
}

#[cfg(test)]
mod tests;
