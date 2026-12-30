//! Cut the copper that a minimum-width opening leaves narrower than the setting.
//!
//! An opening keeps every point that a disc of the minimum width covers while it stays in the
//! copper. Two discs on either side of a narrow gap between obstacles can overlap by any amount:
//! they then leave a neck as thin as that overlap, or two round ends that all but touch. Both
//! look connected or nearly so, yet neither can be made. Each is replaced by a straight slot.
use super::{Operation, Regions, clip};
use crate::board::clearance::index::Tree;
use pcbcraft_geometry::planar::Edge;
use std::f64::consts::PI;

/// Half the width of a slot, for minimum widths large enough to hold it.
const SLOT_HALF_NM: f64 = 50_000.;
/// Round ends closer than this are cut apart. Gerber processing needs about 2.4 µm.
pub(super) const CLOSE_NM: f64 = 5_000.;
/// Edges shorter than this are numerical remnants whose direction means nothing.
pub(super) const SHORT_NM: f64 = 50.;
/// Sine of the smallest turn at a vertex that counts as a corner.
pub(super) const CORNER_SINE: f64 = 0.02;

/// A point where the boundary turns away from the copper, as where two rounded ends overlap.
struct Corner {
    at: [f64; 2],
    region: usize,
    lp: usize,
    /// Distance along the loop from its start.
    along: f64,
}

/// A rounded convex end that the opening made.
struct End {
    center: [f64; 2],
    radius: f64,
    start: f64,
    sweep: f64,
}

/// A rectangle to cut: its middle, the unit direction across the neck, and half its length
/// in that direction.
struct Slot {
    middle: [f64; 2],
    across: [f64; 2],
    half: f64,
}

/// The distance between two points.
pub(super) fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// The start and end point of an edge that ends at `next`, its length, and its unit travel
/// directions at both ends.
pub(super) fn travel(edge: &Edge, next: [f64; 2]) -> ([f64; 2], f64, [[f64; 2]; 2]) {
    match *edge {
        Edge::Line { start_nm } => {
            let length = distance(start_nm, next);
            let along = [(next[0] - start_nm[0]) / length, (next[1] - start_nm[1]) / length];
            (start_nm, length, [along; 2])
        }
        Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
            let angle = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
            let heading = |angle: f64| [-angle.sin() * sweep_rad.signum(), angle.cos() * sweep_rad.signum()];
            (start_nm, radius_nm * sweep_rad.abs(), [heading(angle), heading(angle + sweep_rad)])
        }
    }
}

/// Remove every neck narrower than `narrowest_nm` from copper opened at `radius_nm`, and cut
/// apart rounded ends closer than [`CLOSE_NM`]. Each cut is a slot across the neck, 0.1 mm wide
/// or the opening's diameter when that is less. Copper is only ever removed, so clearances stay.
///
/// A neck of opened copper always runs between two corners: at a smooth boundary point a whole
/// disc of the opening fits, which leaves no room for a neck there. So only pairs of corners
/// and pairs of rounded ends are compared. A cut that the kernel refuses is left out, and an
/// unreadable boundary leaves the copper unchanged; the fabrication check still reports what
/// cannot be written.
pub(super) fn cut_apart(opened: Regions, radius_nm: i64, narrowest_nm: i64) -> Regions {
    let slots = slots(&opened, radius_nm as f64, narrowest_nm as f64);
    if slots.is_empty() {
        return opened;
    }
    let half_width = SLOT_HALF_NM.min(radius_nm as f64);
    let shapes: Vec<_> = slots
        .iter()
        .filter_map(|slot| {
            let ([x, y], [u, v]) = (slot.middle, slot.across);
            let corner = |across: f64, along: f64| {
                [
                    (x + u * across * slot.half - v * along * half_width).round() as i64,
                    (y + v * across * slot.half + u * along * half_width).round() as i64,
                ]
            };
            Regions::polygon(&[corner(-1., -1.), corner(1., -1.), corner(1., 1.), corner(-1., 1.)]).ok()
        })
        .collect();
    if let Some(cut) = opened.difference_many(&shapes) {
        return cut;
    }
    shapes.iter().fold(opened, |copper, slot| clip(&copper, slot, Operation::Difference).unwrap_or(copper))
}

/// Find the slots that [`cut_apart`] cuts, without duplicates.
fn slots(opened: &Regions, radius: f64, narrowest: f64) -> Vec<Slot> {
    let Ok(boundaries) = opened.boundaries() else { return Vec::new() };
    let (mut corners, mut ends, mut lengths) = (Vec::new(), Vec::new(), Vec::new());
    for (region, boundary) in boundaries.iter().enumerate() {
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            let (lp, mut along) = (lengths.len(), 0.);
            let start = |edge: &Edge| match *edge {
                Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
            };
            let mut pieces = Vec::with_capacity(edges.len());
            for (index, edge) in edges.iter().enumerate() {
                let (at, length, headings) = travel(edge, start(&edges[(index + 1) % edges.len()]));
                if length >= SHORT_NM {
                    pieces.push((at, along, headings));
                }
                along += length;
                if let Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } = *edge
                    && sweep_rad > 0.
                    && radius_nm <= radius + SHORT_NM
                    && radius_nm >= radius - CLOSE_NM
                {
                    let start = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                    ends.push(End { center: center_nm, radius: radius_nm, start, sweep: sweep_rad });
                }
            }
            lengths.push(along);
            // Material lies to the left of every loop, so a right turn is a corner of an obstacle.
            for index in 0..pieces.len() {
                let (at, along, [[u, v], _]) = pieces[index];
                let [x, y] = pieces[(index + pieces.len() - 1) % pieces.len()].2[1];
                if x * v - y * u < -CORNER_SINE {
                    corners.push(Corner { at, region, lp, along });
                }
            }
        }
    }
    let mut slots: Vec<Slot> = Vec::new();
    let mut add = |slot: Slot| {
        let known = |other: &Slot| {
            distance(other.middle, slot.middle) < CLOSE_NM && (other.across[0] * slot.across[0] + other.across[1] * slot.across[1]).abs() > 0.9
        };
        if !slots.iter().any(known) {
            slots.push(slot);
        }
    };
    let point = |[x, y]: [f64; 2]| [x, y, x, y];
    // A slot reaches past the neck so that it also covers walls that recede at up to 45°.
    let margin = SLOT_HALF_NM.min(radius);
    let tree = Tree::new(corners.iter().map(|corner| point(corner.at)).collect());
    for (index, p) in corners.iter().enumerate() {
        for other in tree.candidates(point(p.at), narrowest).into_iter().filter(|other| *other > index) {
            let q = &corners[other];
            let width = distance(p.at, q.at);
            if p.region != q.region || width >= narrowest || width < 1. {
                continue;
            }
            if p.lp == q.lp {
                // One disc resting on both corners bulges past them by less than half a turn.
                // Copper that goes on beyond a neck holds a whole disc, so it runs further.
                let run = (p.along - q.along).abs();
                if run.min(lengths[p.lp] - run) < PI * radius * 0.999 {
                    continue;
                }
            }
            let middle = [(p.at[0] + q.at[0]) / 2., (p.at[1] + q.at[1]) / 2.];
            let inside = opened.contains([middle[0].round() as i64, middle[1].round() as i64]);
            if matches!(inside, Ok(Some(true))) || (width < CLOSE_NM && matches!(inside, Ok(None))) {
                let across = [(q.at[0] - p.at[0]) / width, (q.at[1] - p.at[1]) / width];
                add(Slot { middle, across, half: width / 2. + 1.1 * margin });
            }
        }
    }
    let tree = Tree::new(ends.iter().map(|end| point(end.center)).collect());
    for (index, p) in ends.iter().enumerate() {
        for other in tree.candidates(point(p.center), 2. * radius + CLOSE_NM).into_iter().filter(|other| *other > index) {
            let q = &ends[other];
            let apart = distance(p.center, q.center);
            let gap = apart - p.radius - q.radius;
            if !(-1. ..CLOSE_NM).contains(&gap) {
                continue;
            }
            let [x, y] = [(q.center[0] - p.center[0]) / apart, (q.center[1] - p.center[1]) / apart];
            if !faces(p, [x, y]) || !faces(q, [-x, -y]) {
                continue;
            }
            let reach = p.radius + gap / 2.;
            // Far enough sideways for the round ends to recede by the slot's half width, and past the
            // walls beside them as for a neck.
            let half = (2. * radius * margin).sqrt().min(radius) + 1.1 * margin;
            add(Slot { middle: [p.center[0] + x * reach, p.center[1] + y * reach], across: [-y, x], half });
        }
    }
    slots
}

/// Whether the arc of a rounded end includes the point in this direction from its centre.
fn faces(end: &End, [x, y]: [f64; 2]) -> bool {
    let slack = SHORT_NM / end.radius;
    (y.atan2(x) - end.start + slack).rem_euclid(2. * PI) <= end.sweep + 2. * slack
}
