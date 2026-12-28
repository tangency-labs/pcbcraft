//! Through openings of the board substrate: join the ones that overlap, cut them and extrude.

use solidcore_ops::{Body, BooleanOp, prism};
use solidcore_record::{Loop2, Plane, Region2, Vec2};

use super::ops_error;
use crate::planar::{Regions, TOLERANCE_NM};
use crate::substrate::{
    BoardPoint, RoundDrill, SlotDrill,
    preview::{Opening, path_distance},
};
use crate::{ErrorCode, GeometryError, NM_PER_MM, Result};

/// How far two openings must reach into each other to be joined, in nanometres: the planar
/// kernel's tolerance. Openings that only touch have no common area, so their union would be
/// pinched to a point.
const OVERLAP_NM: f64 = TOLERANCE_NM;
/// How much stock surrounds a group of openings that is tried on its own.
const MARGIN_NM: f64 = 1_000_000.0;

/// One through opening: its tool path and its exact cutter profile.
#[derive(Clone)]
pub(super) struct Through {
    opening: Opening,
    profile: Regions,
}

impl Through {
    /// A round drill, cut as a full circle.
    pub(super) fn round(drill: RoundDrill) -> Result<Self> {
        let opening = Opening { ends: [drill.center; 2], radius: drill.diameter_nm as f64 * 0.5 };
        Ok(Self { opening, profile: Regions::circle(drill.center.0, drill.diameter_nm)? })
    }

    /// A straight slot with round ends. Refuses one outside the geometry range.
    pub(super) fn slot(slot: SlotDrill) -> Result<Self> {
        Ok(Self { opening: Opening { ends: slot.ends, radius: slot.width_nm as f64 * 0.5 }, profile: slot.profile()? })
    }

    /// The middle of the opening, to the nanometre.
    fn center(&self) -> BoardPoint {
        let [BoardPoint([ax, ay]), BoardPoint([bx, by])] = self.opening.ends;
        BoardPoint([ax + (bx - ax) / 2, ay + (by - ay) / 2])
    }
}

/// Cut the openings from the stock and extrude what is left from Z = 0 to `thickness_nm`.
///
/// # Errors
/// Returns the kernel's refusal, or `invalid_params` when no material is left. When openings
/// that overlap each other cannot be cut even from a plain block around them, the error
/// carries their centres (see [`GeometryError::openings`]).
pub(super) fn cut(stock: &[Region2], openings: &[Through], thickness_nm: i64) -> Result<Body> {
    let groups = overlapping(openings);
    cut_groups(stock, openings, &groups, thickness_nm).map_err(|error| {
        if error.code() == ErrorCode::InvalidParams {
            return error;
        }
        let refused = groups.iter().filter(|group| group.len() > 1).map(|group| members(openings, group)).filter(|group| {
            let whole = [(0..group.len()).collect()];
            block_around(group).is_some_and(|block| cut_groups(&[block], group, &whole, thickness_nm).is_err())
        });
        let centers = refused.flatten().map(|opening| opening.center()).collect();
        error.with_openings(centers)
    })
}

/// Cut each group of overlapping openings as one joined profile. The kernel's own union of
/// overlapping circles can leave a boundary that fails the solid's validity check, depending
/// on where the circles lie (#1962). If the openings cannot be joined, or the kernel refuses
/// the joined profiles, cut them separately instead. When that fails too, a refusal of the
/// joined profiles is the one reported. Openings that leave no material are not tried again.
fn cut_groups(stock: &[Region2], openings: &[Through], groups: &[Vec<usize>], thickness_nm: i64) -> Result<Body> {
    let separate = || -> Vec<_> { openings.iter().flat_map(|opening| opening.profile.clone().into_profiles()).collect() };
    if groups.iter().all(|group| group.len() < 2) {
        return extrude(stock, &separate(), thickness_nm);
    }
    let Ok(cutters) = joined(openings, groups) else { return extrude(stock, &separate(), thickness_nm) };
    match extrude(stock, &cutters, thickness_nm) {
        Err(error) if error.code() != ErrorCode::InvalidParams => extrude(stock, &separate(), thickness_nm).map_err(|_| error),
        result => result,
    }
}

/// One cutter profile per group, with the profiles of overlapping openings united.
fn joined(openings: &[Through], groups: &[Vec<usize>]) -> Result<Vec<Region2>> {
    let mut cutters = Vec::with_capacity(groups.len());
    for group in groups {
        let profiles: Vec<_> = members(openings, group).into_iter().map(|opening| opening.profile).collect();
        let profile = if let [only] = profiles.as_slice() { only.clone() } else { Regions::union_all(&profiles)? };
        cutters.extend(profile.into_profiles());
    }
    Ok(cutters)
}

/// Subtract the cutters in the plane and extrude the remaining material.
fn extrude(stock: &[Region2], cutters: &[Region2], thickness_nm: i64) -> Result<Body> {
    let remaining = if cutters.is_empty() {
        stock.to_vec()
    } else {
        prism::planar_regions_boolean(stock, cutters, BooleanOp::Subtract, prism::EXTRUDE_TOLERANCE)
            .map_err(|e| ops_error("subtract board drills", e))?
    };
    if remaining.is_empty() {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "through drills remove all board material"));
    }
    prism::extrude_planar_regions(&Plane::XY, &remaining, 0.0, thickness_nm as f64 / NM_PER_MM as f64)
        .map_err(|e| ops_error("extrude board substrate", e))
}

/// Copies of the openings in one group, in the group's order.
fn members(openings: &[Through], group: &[usize]) -> Vec<Through> {
    group.iter().filter_map(|&index| openings.get(index).cloned()).collect()
}

/// A rectangle of stock with room around every opening. `None` for no openings.
fn block_around(openings: &[Through]) -> Option<Region2> {
    let [x0, y0, x1, y1] = openings
        .iter()
        .filter_map(|opening| opening.profile.bounds_nm())
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
    let mm = |nm: f64| nm / NM_PER_MM as f64;
    let (x0, y0, x1, y1) = (mm(x0 - MARGIN_NM), mm(y0 - MARGIN_NM), mm(x1 + MARGIN_NM), mm(y1 + MARGIN_NM));
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| Vec2 { x, y });
    Some(Region2 { outer: Loop2::polygon(&corners), holes: Vec::new() })
}

/// Group the openings that overlap, directly or through others. Every opening is in exactly
/// one group; groups and their members keep the input order.
fn overlapping(openings: &[Through]) -> Vec<Vec<usize>> {
    let shapes: Vec<_> = openings.iter().map(|opening| opening.opening).collect();
    // Visit openings by their smallest X. Earlier openings that start further left than the
    // widest envelope cannot reach the current one.
    let widest = shapes.iter().map(|shape| shape.extent_x()).fold(0.0, f64::max);
    let mut order: Vec<_> = (0..shapes.len()).collect();
    order.sort_by(|&a, &b| shapes[a].min_x().total_cmp(&shapes[b].min_x()));
    // Overlapping openings share a root, the first of them in the input. Only the roots are kept,
    // not the pairs, which can be as many as the square of the openings.
    let mut parents: Vec<_> = (0..shapes.len()).collect();
    for (visited, &index) in order.iter().enumerate() {
        let shape = shapes[index];
        for &other in order[..visited].iter().rev().take_while(|&&other| shape.min_x() - shapes[other].min_x() <= widest) {
            if path_distance(shape.path(), shapes[other].path()) < shape.radius + shapes[other].radius - OVERLAP_NM {
                let (a, b) = (root(&mut parents, index), root(&mut parents, other));
                parents[a.max(b)] = a.min(b);
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut places = vec![0; shapes.len()];
    for index in 0..shapes.len() {
        let first = root(&mut parents, index);
        if first == index {
            places[index] = groups.len();
            groups.push(vec![index]);
        } else {
            groups[places[first]].push(index);
        }
    }
    groups
}

/// The root of `index`, the only member of its group that is its own parent. Shortens the path
/// it follows, so later look-ups stay fast.
fn root(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: i64 = NM_PER_MM;

    fn round(x: i64, y: i64, diameter_nm: i64) -> Through {
        Through::round(RoundDrill { center: BoardPoint([x, y]), diameter_nm }).unwrap()
    }

    /// Chains and slots join, a hole inside another joins it, and holes that only touch or lie
    /// apart stay on their own.
    #[test]
    fn only_openings_that_overlap_are_grouped() {
        let slot = Through::slot(SlotDrill { ends: [BoardPoint([10 * MM, 0]), BoardPoint([14 * MM, 0])], width_nm: MM }).unwrap();
        let openings = [
            round(0, 0, MM),
            round(12 * MM, 700_000, MM),
            round(1_600_000, 0, MM),
            round(800_000, 0, MM),
            slot,
            round(20 * MM, 0, MM),
            round(21 * MM, 0, MM),
            round(20 * MM, 100_000, 200_000),
        ];
        assert_eq!(overlapping(&openings), [vec![0, 2, 3], vec![1, 4], vec![5, 7], vec![6]]);
        assert!(overlapping(&[]).is_empty());
    }
}
